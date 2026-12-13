use crate::call_resolver::ClassCatalog;
use rust_asm::class_reader::{
    AttributeInfo, ClassFile, CodeAttribute, ExceptionTableEntry, StackMapFrame,
    VerificationTypeInfo,
};
use rust_asm::constant_pool::{ConstantPoolBuilder, CpInfo};
use rust_asm::opcodes;
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Debug, Clone, PartialEq, Eq)]
enum FrameType {
    Top,
    Integer,
    Float,
    Long,
    Double,
    Null,
    UninitializedThis,
    Object(String),
    Uninitialized(u16),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FrameState {
    locals: Vec<FrameType>,
    stack: Vec<FrameType>,
}

pub(crate) struct ComputedCodeFrames {
    pub max_stack: u16,
    pub max_locals: u16,
    pub stack_map: Vec<StackMapFrame>,
}

pub(crate) fn compute_class_frames(
    class_file: &ClassFile,
    catalog: &ClassCatalog,
    cp: &mut ConstantPoolBuilder,
) -> Result<Vec<Option<ComputedCodeFrames>>, String> {
    let this_name = class_file
        .class_name(class_file.this_class)
        .map_err(|e| format!("{e:?}"))?
        .to_string();
    let mut results = Vec::with_capacity(class_file.methods.len());
    for method in &class_file.methods {
        let name = cp_utf8(&class_file.constant_pool, method.name_index)?;
        let descriptor = cp_utf8(&class_file.constant_pool, method.descriptor_index)?;
        let code = method.attributes.iter().find_map(|attr| match attr {
            AttributeInfo::Code(code) => Some(code),
            _ => None,
        });
        let Some(code) = code else {
            results.push(None);
            continue;
        };
        let computed = compute_method_frames(
            &this_name,
            method.access_flags,
            name,
            descriptor,
            code,
            &class_file.constant_pool,
            catalog,
            cp,
        )?;
        results.push(Some(computed));
    }
    Ok(results)
}

#[allow(clippy::too_many_arguments)]
fn compute_method_frames(
    class_name: &str,
    access_flags: u16,
    method_name: &str,
    descriptor: &str,
    code: &CodeAttribute,
    raw_cp: &[CpInfo],
    catalog: &ClassCatalog,
    cp: &mut ConstantPoolBuilder,
) -> Result<ComputedCodeFrames, String> {
    if code.code.len() > 65535 {
        return Err(format!(
            "code too large in {class_name}::{method_name}{descriptor}"
        ));
    }
    let insns = parse_instructions(&code.code)?;
    let initial = initial_frame(class_name, access_flags, method_name, descriptor)?;
    if insns.is_empty() {
        return Ok(ComputedCodeFrames {
            max_stack: 0,
            max_locals: initial.locals.len() as u16,
            stack_map: Vec::new(),
        });
    }

    // With no branches, handlers or early terminators, every instruction has
    // exactly one incoming frame. Execute the same transfers without storing
    // and cloning a frame at every bytecode offset. Non-terminating methods
    // retain the general path's missing-instruction diagnostic.
    if code.exception_table.is_empty()
        && matches!(insns.last().unwrap().opcode, opcodes::IRETURN..=opcodes::RETURN | opcodes::ATHROW)
        && insns[..insns.len() - 1].iter().all(|insn| !matches!(insn.opcode,
            opcodes::IFEQ..=opcodes::JSR | opcodes::RET | opcodes::WIDE
            | opcodes::IFNULL | opcodes::IFNONNULL | opcodes::GOTO_W | opcodes::JSR_W
            | opcodes::TABLESWITCH | opcodes::LOOKUPSWITCH
            | opcodes::IRETURN..=opcodes::RETURN | opcodes::ATHROW))
    {
        let mut frame = initial;
        let mut max_stack = stack_slots(&frame.stack);
        let mut max_locals = frame.locals.len();
        for insn in &insns {
            frame = execute_instruction_owned(insn, frame, class_name, raw_cp)?;
            max_stack = max_stack.max(stack_slots(&frame.stack));
            max_locals = max_locals.max(frame.locals.len());
        }
        return Ok(ComputedCodeFrames {
            max_stack: max_stack as u16,
            max_locals: max_locals as u16,
            stack_map: Vec::new(),
        });
    }

    let mut insn_index = HashMap::with_capacity(insns.len());
    for (index, insn) in insns.iter().enumerate() {
        insn_index.insert(insn.offset, index);
    }

    let handlers = build_exception_handlers(&code.exception_table, raw_cp)?;
    let handler_common = handler_common_types(&handlers, catalog);
    let mut frame_targets = HashSet::new();
    for insn in &insns {
        collect_branch_targets(insn, &mut frame_targets);
    }
    for handler in &handlers {
        frame_targets.insert(handler.handler_pc);
    }

    let mut frames: HashMap<u16, FrameState> = HashMap::new();
    let mut worklist = VecDeque::new();
    let mut in_worklist = HashSet::new();
    frames.insert(0, initial.clone());
    worklist.push_back(0u16);
    in_worklist.insert(0u16);

    let mut max_stack = stack_slots(&initial.stack);
    let mut max_locals = initial.locals.len();
    let mut iterations = 0usize;

    while let Some(offset) = worklist.pop_front() {
        in_worklist.remove(&offset);
        iterations += 1;
        if iterations > 200_000 {
            return Err(format!(
                "frame analysis exceeded iteration limit in {class_name}::{method_name}{descriptor}"
            ));
        }

        let Some(&index) = insn_index.get(&offset) else {
            return Err(format!(
                "missing instruction at {offset} in {class_name}::{method_name}{descriptor}"
            ));
        };
        let insn = &insns[index];
        let frame = frames[&offset].clone();
        max_stack = max_stack.max(stack_slots(&frame.stack));
        max_locals = max_locals.max(frame.locals.len());

        let out_frame = execute_instruction(insn, &frame, class_name, raw_cp)?;
        max_stack = max_stack.max(stack_slots(&out_frame.stack));
        max_locals = max_locals.max(out_frame.locals.len());

        for succ in instruction_successors(insn) {
            if let Some(next_frame) = merge_frame(&out_frame, frames.get(&succ), catalog) {
                frames.insert(succ, next_frame);
                if in_worklist.insert(succ) {
                    worklist.push_back(succ);
                }
            }
        }

        for handler in handlers.iter().filter(|item| item.covers(offset)) {
            let exception_type = handler_common
                .get(&handler.handler_pc)
                .cloned()
                .unwrap_or_else(|| handler.exception_type.clone());
            let handler_frame = FrameState {
                locals: frame.locals.clone(),
                stack: vec![exception_type],
            };
            max_stack = max_stack.max(stack_slots(&handler_frame.stack));
            max_locals = max_locals.max(handler_frame.locals.len());
            if let Some(next_frame) =
                merge_frame(&handler_frame, frames.get(&handler.handler_pc), catalog)
            {
                frames.insert(handler.handler_pc, next_frame);
                if in_worklist.insert(handler.handler_pc) {
                    worklist.push_back(handler.handler_pc);
                }
            }
        }
    }

    // The writer preserves offsets by replacing unreachable intervals with
    // NOP...ATHROW. Those blocks need a frame despite having no incoming edge.
    let mut in_dead = false;
    for insn in &insns {
        if frames.contains_key(&insn.offset) { in_dead = false; }
        else if !in_dead {
            frames.insert(insn.offset, FrameState {
                locals: Vec::new(), stack: vec![FrameType::Object("java/lang/Throwable".into())],
            });
            frame_targets.insert(insn.offset);
            max_stack = max_stack.max(1);
            in_dead = true;
        }
    }
    let mut offsets: Vec<u16> = frame_targets
        .into_iter()
        .filter(|offset| frames.contains_key(offset))
        .collect();
    offsets.sort_unstable();

    let mut stack_map = Vec::with_capacity(offsets.len());
    let mut previous_offset: i32 = -1;
    for offset in offsets {
        let frame = &frames[&offset];
        let locals = compact_locals(&frame.locals);
        let offset_delta = (offset as i32 - previous_offset - 1) as u16;
        previous_offset = offset as i32;
        let locals_info = locals
            .iter()
            .map(|value| to_verification_type(value, cp))
            .collect();
        let stack_info = frame
            .stack
            .iter()
            .map(|value| to_verification_type(value, cp))
            .collect();
        stack_map.push(StackMapFrame::FullFrame {
            offset_delta,
            locals: locals_info,
            stack: stack_info,
        });
    }

    Ok(ComputedCodeFrames {
        max_stack: max_stack as u16,
        max_locals: max_locals as u16,
        stack_map,
    })
}

fn collect_branch_targets(insn: &ParsedInstruction, targets: &mut HashSet<u16>) {
    match insn.opcode {
        opcodes::IFEQ..=opcodes::JSR
        | opcodes::IFNULL
        | opcodes::IFNONNULL
        | opcodes::GOTO_W
        | opcodes::JSR_W => {
            if let Some(target) = jump_target(insn) {
                targets.insert(target);
            }
        }
        opcodes::TABLESWITCH => {
            if let Operand::TableSwitch {
                default_offset,
                offsets,
                ..
            } = &insn.operand
            {
                targets.insert((insn.offset as i32 + default_offset) as u16);
                for offset in offsets {
                    targets.insert((insn.offset as i32 + *offset) as u16);
                }
            }
        }
        opcodes::LOOKUPSWITCH => {
            if let Operand::LookupSwitch {
                default_offset,
                pairs,
            } = &insn.operand
            {
                targets.insert((insn.offset as i32 + default_offset) as u16);
                for (_, offset) in pairs {
                    targets.insert((insn.offset as i32 + *offset) as u16);
                }
            }
        }
        _ => {}
    }
}

fn initial_frame(
    class_name: &str,
    access_flags: u16,
    method_name: &str,
    descriptor: &str,
) -> Result<FrameState, String> {
    let mut locals = Vec::new();
    if access_flags & rust_asm::constants::ACC_STATIC == 0 {
        if method_name == "<init>" {
            locals.push(FrameType::UninitializedThis);
        } else {
            locals.push(FrameType::Object(class_name.to_string()));
        }
    }
    let (params, _) = parse_method_descriptor(descriptor)?;
    for param in params {
        push_local_type(&mut locals, param);
    }
    Ok(FrameState {
        locals,
        stack: Vec::new(),
    })
}

fn push_local_type(locals: &mut Vec<FrameType>, ty: FieldType) {
    match ty {
        FieldType::Long => {
            locals.push(FrameType::Long);
            locals.push(FrameType::Top);
        }
        FieldType::Double => {
            locals.push(FrameType::Double);
            locals.push(FrameType::Top);
        }
        FieldType::Float => locals.push(FrameType::Float),
        FieldType::Boolean
        | FieldType::Byte
        | FieldType::Char
        | FieldType::Short
        | FieldType::Int => locals.push(FrameType::Integer),
        FieldType::Object(name) => locals.push(FrameType::Object(name)),
        FieldType::Array(desc) => locals.push(FrameType::Object(desc)),
        FieldType::Void => {}
    }
}

#[derive(Debug, Clone)]
struct ExceptionHandlerInfo {
    start_pc: u16,
    end_pc: u16,
    handler_pc: u16,
    exception_type: FrameType,
}

impl ExceptionHandlerInfo {
    fn covers(&self, offset: u16) -> bool {
        offset >= self.start_pc && offset < self.end_pc
    }
}

fn build_exception_handlers(
    table: &[ExceptionTableEntry],
    cp: &[CpInfo],
) -> Result<Vec<ExceptionHandlerInfo>, String> {
    let mut handlers = Vec::with_capacity(table.len());
    for entry in table {
        let exception_type = if entry.catch_type == 0 {
            FrameType::Object("java/lang/Throwable".to_string())
        } else {
            FrameType::Object(cp_class_name(cp, entry.catch_type)?.to_string())
        };
        handlers.push(ExceptionHandlerInfo {
            start_pc: entry.start_pc,
            end_pc: entry.end_pc,
            handler_pc: entry.handler_pc,
            exception_type,
        });
    }
    Ok(handlers)
}

fn handler_common_types(
    handlers: &[ExceptionHandlerInfo],
    catalog: &ClassCatalog,
) -> HashMap<u16, FrameType> {
    let mut map: HashMap<u16, FrameType> = HashMap::new();
    for handler in handlers {
        map.entry(handler.handler_pc)
            .and_modify(|existing| {
                *existing = merge_type(existing, &handler.exception_type, catalog);
            })
            .or_insert_with(|| handler.exception_type.clone());
    }
    map
}

fn merge_frame(
    frame: &FrameState,
    existing: Option<&FrameState>,
    catalog: &ClassCatalog,
) -> Option<FrameState> {
    match existing {
        None => Some(frame.clone()),
        Some(other) => {
            let merged = FrameState {
                locals: merge_vec(&frame.locals, &other.locals, catalog),
                stack: merge_vec(&frame.stack, &other.stack, catalog),
            };
            (merged != *other).then_some(merged)
        }
    }
}

fn merge_vec(a: &[FrameType], b: &[FrameType], catalog: &ClassCatalog) -> Vec<FrameType> {
    let len = a.len().max(b.len());
    let mut merged = Vec::with_capacity(len);
    for i in 0..len {
        let left = a.get(i).cloned().unwrap_or(FrameType::Top);
        let right = b.get(i).cloned().unwrap_or(FrameType::Top);
        merged.push(merge_type(&left, &right, catalog));
    }
    merged
}

fn merge_type(a: &FrameType, b: &FrameType, catalog: &ClassCatalog) -> FrameType {
    if a == b {
        return a.clone();
    }
    match (a, b) {
        (FrameType::Top, _) | (_, FrameType::Top) => FrameType::Top,
        (FrameType::Null, FrameType::Object(name)) | (FrameType::Object(name), FrameType::Null) => {
            FrameType::Object(name.clone())
        }
        (FrameType::Object(left), FrameType::Object(right)) => {
            FrameType::Object(catalog.common_superclass(left, right))
        }
        (FrameType::Object(_), FrameType::Uninitialized(_))
        | (FrameType::Uninitialized(_), FrameType::Object(_))
        | (FrameType::UninitializedThis, FrameType::Object(_))
        | (FrameType::Object(_), FrameType::UninitializedThis) => {
            FrameType::Object("java/lang/Object".to_string())
        }
        _ => FrameType::Top,
    }
}

fn compact_locals(locals: &[FrameType]) -> Vec<FrameType> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < locals.len() {
        match locals[i] {
            FrameType::Top => {
                if i > 0 && matches!(locals[i - 1], FrameType::Long | FrameType::Double) {
                    i += 1;
                    continue;
                }
                out.push(FrameType::Top);
            }
            FrameType::Long | FrameType::Double => {
                out.push(locals[i].clone());
                if i + 1 < locals.len() && matches!(locals[i + 1], FrameType::Top) {
                    i += 1;
                }
            }
            _ => out.push(locals[i].clone()),
        }
        i += 1;
    }
    while matches!(out.last(), Some(FrameType::Top)) {
        out.pop();
    }
    out
}

fn to_verification_type(value: &FrameType, cp: &mut ConstantPoolBuilder) -> VerificationTypeInfo {
    match value {
        FrameType::Top => VerificationTypeInfo::Top,
        FrameType::Integer => VerificationTypeInfo::Integer,
        FrameType::Float => VerificationTypeInfo::Float,
        FrameType::Long => VerificationTypeInfo::Long,
        FrameType::Double => VerificationTypeInfo::Double,
        FrameType::Null => VerificationTypeInfo::Null,
        FrameType::UninitializedThis => VerificationTypeInfo::UninitializedThis,
        FrameType::Uninitialized(offset) => VerificationTypeInfo::Uninitialized { offset: *offset },
        FrameType::Object(name) => VerificationTypeInfo::Object {
            cpool_index: cp.class(name),
        },
    }
}

fn stack_slots(stack: &[FrameType]) -> usize {
    stack
        .iter()
        .map(|value| if is_category2(value) { 2 } else { 1 })
        .sum()
}

fn is_category2(value: &FrameType) -> bool {
    matches!(value, FrameType::Long | FrameType::Double)
}

fn load_local(locals: &[FrameType], index: u16, fallback: FrameType) -> FrameType {
    locals.get(index as usize).cloned().unwrap_or(fallback)
}

fn store_local(locals: &mut Vec<FrameType>, index: u16, value: FrameType) {
    let idx = index as usize;
    if locals.len() <= idx {
        locals.resize(idx + 1, FrameType::Top);
    }
    // Reusing the second slot of a long or double invalidates the whole
    // previous value, including on edges to exception handlers (JVMS 2.6.1).
    if idx > 0 && is_category2(&locals[idx - 1]) {
        locals[idx - 1] = FrameType::Top;
    }
    locals[idx] = value.clone();
    if is_category2(&value) {
        if locals.len() <= idx + 1 {
            locals.resize(idx + 2, FrameType::Top);
        }
        locals[idx + 1] = FrameType::Top;
    }
}

fn execute_instruction(
    insn: &ParsedInstruction,
    frame: &FrameState,
    class_name: &str,
    cp: &[CpInfo],
) -> Result<FrameState, String> {
    execute_instruction_owned(insn, frame.clone(), class_name, cp)
}

fn execute_instruction_owned(
    insn: &ParsedInstruction,
    frame: FrameState,
    class_name: &str,
    cp: &[CpInfo],
) -> Result<FrameState, String> {
    let FrameState { mut locals, mut stack } = frame;

    let pop = |stack: &mut Vec<FrameType>| {
        stack
            .pop()
            .ok_or_else(|| format!("stack underflow at {}", insn.offset))
    };

    match insn.opcode {
        opcodes::NOP => {}
        opcodes::ACONST_NULL => stack.push(FrameType::Null),
        opcodes::ICONST_M1..=opcodes::ICONST_5 | opcodes::BIPUSH | opcodes::SIPUSH => {
            stack.push(FrameType::Integer)
        }
        opcodes::LCONST_0 | opcodes::LCONST_1 => stack.push(FrameType::Long),
        opcodes::FCONST_0..=opcodes::FCONST_2 => stack.push(FrameType::Float),
        opcodes::DCONST_0 | opcodes::DCONST_1 => stack.push(FrameType::Double),
        opcodes::LDC..=opcodes::LDC2_W => stack.push(ldc_type(insn, cp)?),
        opcodes::ILOAD..=opcodes::ALOAD => {
            let index = var_index(insn)?;
            stack.push(
                locals
                    .get(index as usize)
                    .cloned()
                    .unwrap_or(FrameType::Top),
            );
        }
        opcodes::ILOAD_0..=opcodes::ILOAD_3 => stack.push(load_local(
            &locals,
            (insn.opcode - opcodes::ILOAD_0) as u16,
            FrameType::Integer,
        )),
        opcodes::LLOAD_0..=opcodes::LLOAD_3 => stack.push(load_local(
            &locals,
            (insn.opcode - opcodes::LLOAD_0) as u16,
            FrameType::Long,
        )),
        opcodes::FLOAD_0..=opcodes::FLOAD_3 => stack.push(load_local(
            &locals,
            (insn.opcode - opcodes::FLOAD_0) as u16,
            FrameType::Float,
        )),
        opcodes::DLOAD_0..=opcodes::DLOAD_3 => stack.push(load_local(
            &locals,
            (insn.opcode - opcodes::DLOAD_0) as u16,
            FrameType::Double,
        )),
        opcodes::ALOAD_0..=opcodes::ALOAD_3 => stack.push(load_local(
            &locals,
            (insn.opcode - opcodes::ALOAD_0) as u16,
            FrameType::Object(class_name.to_string()),
        )),
        opcodes::IALOAD..=opcodes::SALOAD => {
            pop(&mut stack)?;
            let array_ref = pop(&mut stack)?;
            let ty = match insn.opcode {
                opcodes::IALOAD | opcodes::BALOAD..=opcodes::SALOAD => FrameType::Integer,
                opcodes::LALOAD => FrameType::Long,
                opcodes::FALOAD => FrameType::Float,
                opcodes::DALOAD => FrameType::Double,
                opcodes::AALOAD => if matches!(array_ref, FrameType::Null) {
                    FrameType::Null
                } else {
                    array_element_type(&array_ref)
                        .unwrap_or_else(|| FrameType::Object("java/lang/Object".to_string()))
                },
                _ => FrameType::Top,
            };
            stack.push(ty);
        }
        opcodes::ISTORE..=opcodes::ASTORE => {
            let index = var_index(insn)?;
            let value = pop(&mut stack)?;
            store_local(&mut locals, index, value);
        }
        opcodes::ISTORE_0..=opcodes::ISTORE_3 => {
            let value = pop(&mut stack)?;
            store_local(&mut locals, (insn.opcode - opcodes::ISTORE_0) as u16, value);
        }
        opcodes::LSTORE_0..=opcodes::LSTORE_3 => {
            let value = pop(&mut stack)?;
            store_local(&mut locals, (insn.opcode - opcodes::LSTORE_0) as u16, value);
        }
        opcodes::FSTORE_0..=opcodes::FSTORE_3 => {
            let value = pop(&mut stack)?;
            store_local(&mut locals, (insn.opcode - opcodes::FSTORE_0) as u16, value);
        }
        opcodes::DSTORE_0..=opcodes::DSTORE_3 => {
            let value = pop(&mut stack)?;
            store_local(&mut locals, (insn.opcode - opcodes::DSTORE_0) as u16, value);
        }
        opcodes::ASTORE_0..=opcodes::ASTORE_3 => {
            let value = pop(&mut stack)?;
            store_local(&mut locals, (insn.opcode - opcodes::ASTORE_0) as u16, value);
        }
        opcodes::IASTORE..=opcodes::SASTORE => {
            pop(&mut stack)?;
            pop(&mut stack)?;
            pop(&mut stack)?;
        }
        opcodes::POP => {
            pop(&mut stack)?;
        }
        opcodes::POP2 => {
            let v1 = pop(&mut stack)?;
            if !is_category2(&v1) {
                pop(&mut stack)?;
            }
        }
        opcodes::DUP => {
            let v1 = pop(&mut stack)?;
            stack.push(v1.clone());
            stack.push(v1);
        }
        opcodes::DUP_X1 => {
            let v1 = pop(&mut stack)?;
            let v2 = pop(&mut stack)?;
            stack.push(v1.clone());
            stack.push(v2);
            stack.push(v1);
        }
        opcodes::DUP_X2 => {
            let v1 = pop(&mut stack)?;
            let v2 = pop(&mut stack)?;
            if is_category2(&v2) {
                stack.push(v1.clone());
                stack.push(v2);
                stack.push(v1);
            } else {
                let v3 = pop(&mut stack)?;
                stack.push(v1.clone());
                stack.push(v3);
                stack.push(v2);
                stack.push(v1);
            }
        }
        opcodes::DUP2 => {
            let v1 = pop(&mut stack)?;
            if is_category2(&v1) {
                stack.push(v1.clone());
                stack.push(v1);
            } else {
                let v2 = pop(&mut stack)?;
                stack.push(v2.clone());
                stack.push(v1.clone());
                stack.push(v2);
                stack.push(v1);
            }
        }
        opcodes::DUP2_X1 => {
            let v1 = pop(&mut stack)?;
            if is_category2(&v1) {
                let v2 = pop(&mut stack)?;
                stack.push(v1.clone());
                stack.push(v2);
                stack.push(v1);
            } else {
                let v2 = pop(&mut stack)?;
                let v3 = pop(&mut stack)?;
                stack.push(v2.clone());
                stack.push(v1.clone());
                stack.push(v3);
                stack.push(v2);
                stack.push(v1);
            }
        }
        opcodes::DUP2_X2 => {
            let v1 = pop(&mut stack)?;
            if is_category2(&v1) {
                let v2 = pop(&mut stack)?;
                if is_category2(&v2) {
                    stack.push(v1.clone());
                    stack.push(v2);
                    stack.push(v1);
                } else {
                    let v3 = pop(&mut stack)?;
                    stack.push(v1.clone());
                    stack.push(v3);
                    stack.push(v2);
                    stack.push(v1);
                }
            } else {
                let v2 = pop(&mut stack)?;
                let v3 = pop(&mut stack)?;
                if is_category2(&v3) {
                    stack.push(v2.clone());
                    stack.push(v1.clone());
                    stack.push(v3);
                    stack.push(v2);
                    stack.push(v1);
                } else {
                    let v4 = pop(&mut stack)?;
                    stack.push(v2.clone());
                    stack.push(v1.clone());
                    stack.push(v4);
                    stack.push(v3);
                    stack.push(v2);
                    stack.push(v1);
                }
            }
        }
        opcodes::SWAP => {
            let v1 = pop(&mut stack)?;
            let v2 = pop(&mut stack)?;
            stack.push(v1);
            stack.push(v2);
        }
        opcodes::IADD
        | opcodes::ISUB
        | opcodes::IMUL
        | opcodes::IDIV
        | opcodes::IREM
        | opcodes::ISHL
        | opcodes::ISHR
        | opcodes::IUSHR
        | opcodes::IAND
        | opcodes::IOR
        | opcodes::IXOR => {
            pop(&mut stack)?;
            pop(&mut stack)?;
            stack.push(FrameType::Integer);
        }
        opcodes::LADD
        | opcodes::LSUB
        | opcodes::LMUL
        | opcodes::LDIV
        | opcodes::LREM
        | opcodes::LSHL
        | opcodes::LSHR
        | opcodes::LUSHR
        | opcodes::LAND
        | opcodes::LOR
        | opcodes::LXOR => {
            pop(&mut stack)?;
            pop(&mut stack)?;
            stack.push(FrameType::Long);
        }
        opcodes::FADD | opcodes::FSUB | opcodes::FMUL | opcodes::FDIV | opcodes::FREM => {
            pop(&mut stack)?;
            pop(&mut stack)?;
            stack.push(FrameType::Float);
        }
        opcodes::DADD | opcodes::DSUB | opcodes::DMUL | opcodes::DDIV | opcodes::DREM => {
            pop(&mut stack)?;
            pop(&mut stack)?;
            stack.push(FrameType::Double);
        }
        opcodes::INEG | opcodes::I2B..=opcodes::I2S => {
            pop(&mut stack)?;
            stack.push(FrameType::Integer);
        }
        opcodes::LNEG => {
            pop(&mut stack)?;
            stack.push(FrameType::Long);
        }
        opcodes::FNEG => {
            pop(&mut stack)?;
            stack.push(FrameType::Float);
        }
        opcodes::DNEG => {
            pop(&mut stack)?;
            stack.push(FrameType::Double);
        }
        opcodes::IINC => {}
        opcodes::I2L | opcodes::F2L | opcodes::D2L => {
            pop(&mut stack)?;
            stack.push(FrameType::Long);
        }
        opcodes::I2F | opcodes::L2F | opcodes::D2F => {
            pop(&mut stack)?;
            stack.push(FrameType::Float);
        }
        opcodes::I2D | opcodes::L2D | opcodes::F2D => {
            pop(&mut stack)?;
            stack.push(FrameType::Double);
        }
        opcodes::L2I | opcodes::F2I | opcodes::D2I => {
            pop(&mut stack)?;
            stack.push(FrameType::Integer);
        }
        opcodes::LCMP..=opcodes::DCMPG => {
            pop(&mut stack)?;
            pop(&mut stack)?;
            stack.push(FrameType::Integer);
        }
        opcodes::IFEQ..=opcodes::IFLE
        | opcodes::IFNULL
        | opcodes::IFNONNULL
        | opcodes::TABLESWITCH
        | opcodes::LOOKUPSWITCH
        | opcodes::IRETURN..=opcodes::ARETURN
        | opcodes::PUTSTATIC
        | opcodes::ATHROW
        | opcodes::MONITORENTER
        | opcodes::MONITOREXIT => {
            pop(&mut stack)?;
        }
        opcodes::IF_ICMPEQ..=opcodes::IF_ACMPNE | opcodes::PUTFIELD => {
            pop(&mut stack)?;
            pop(&mut stack)?;
        }
        opcodes::GOTO | opcodes::GOTO_W | opcodes::RETURN => {}
        opcodes::JSR | opcodes::RET | opcodes::JSR_W => {
            return Err(format!("jsr/ret not supported at {}", insn.offset));
        }
        opcodes::GETSTATIC => stack.push(field_type(insn, cp)?),
        opcodes::GETFIELD => {
            pop(&mut stack)?;
            stack.push(field_type(insn, cp)?);
        }
        opcodes::INVOKEVIRTUAL..=opcodes::INVOKEDYNAMIC => {
            let (args, ret, owner, is_init) = method_type(insn, cp)?;
            for _ in 0..args.len() {
                pop(&mut stack)?;
            }
            if insn.opcode != opcodes::INVOKESTATIC && insn.opcode != opcodes::INVOKEDYNAMIC {
                let receiver = pop(&mut stack)?;
                if is_init {
                    let init_owner = if receiver == FrameType::UninitializedThis {
                        class_name.to_string()
                    } else {
                        owner
                    };
                    initialize_uninitialized(&mut locals, &mut stack, &receiver, &init_owner);
                }
            }
            if let Some(ret) = ret {
                stack.push(ret);
            }
        }
        opcodes::NEW => stack.push(FrameType::Uninitialized(insn.offset)),
        opcodes::NEWARRAY => {
            pop(&mut stack)?;
            let Operand::U1(atype) = insn.operand else {
                return Err(format!("invalid newarray at {}", insn.offset));
            };
            stack.push(FrameType::Object(newarray_descriptor(atype)?));
        }
        opcodes::ANEWARRAY => {
            pop(&mut stack)?;
            if let Operand::U2(index) = insn.operand {
                let elem = cp_class_name(cp, index)?;
                let desc = if elem.starts_with('[') {
                    format!("[{elem}")
                } else {
                    format!("[L{elem};")
                };
                stack.push(FrameType::Object(desc));
            }
        }
        opcodes::ARRAYLENGTH | opcodes::INSTANCEOF => {
            pop(&mut stack)?;
            stack.push(FrameType::Integer);
        }
        opcodes::CHECKCAST => {
            pop(&mut stack)?;
            if let Operand::U2(index) = insn.operand {
                let class_name = cp_class_name(cp, index)?;
                stack.push(FrameType::Object(class_name.to_string()));
            }
        }
        opcodes::WIDE => {
            if let Operand::Wide { opcode, index, .. } = insn.operand {
                match opcode {
                    opcodes::ILOAD..=opcodes::ALOAD => {
                        stack.push(
                            locals
                                .get(index as usize)
                                .cloned()
                                .unwrap_or(FrameType::Top),
                        );
                    }
                    opcodes::ISTORE..=opcodes::ASTORE => {
                        let value = pop(&mut stack)?;
                        store_local(&mut locals, index, value);
                    }
                    _ => {}
                }
            }
        }
        opcodes::MULTIANEWARRAY => {
            if let Operand::MultiANewArray { index, dims } = insn.operand {
                for _ in 0..dims {
                    pop(&mut stack)?;
                }
                let desc = cp_class_name(cp, index)?;
                stack.push(FrameType::Object(desc.to_string()));
            }
        }
        _ => {}
    }

    Ok(FrameState { locals, stack })
}

fn initialize_uninitialized(
    locals: &mut [FrameType],
    stack: &mut [FrameType],
    receiver: &FrameType,
    owner: &str,
) {
    let init = FrameType::Object(owner.to_string());
    for value in locals.iter_mut().chain(stack.iter_mut()) {
        if value == receiver {
            *value = init.clone();
        }
    }
}

fn array_element_type(value: &FrameType) -> Option<FrameType> {
    let FrameType::Object(desc) = value else {
        return None;
    };
    let element = desc.strip_prefix('[')?;
    if element.starts_with('[') {
        return Some(FrameType::Object(element.to_string()));
    }
    if let Some(name) = element.strip_prefix('L').and_then(|s| s.strip_suffix(';')) {
        return Some(FrameType::Object(name.to_string()));
    }
    match element.chars().next() {
        Some('Z' | 'B' | 'C' | 'S' | 'I') => Some(FrameType::Integer),
        Some('F') => Some(FrameType::Float),
        Some('J') => Some(FrameType::Long),
        Some('D') => Some(FrameType::Double),
        _ => None,
    }
}

fn var_index(insn: &ParsedInstruction) -> Result<u16, String> {
    match insn.operand {
        Operand::U1(value) => Ok(value as u16),
        Operand::Wide { index, .. } => Ok(index),
        _ => Err(format!("missing var index at {}", insn.offset)),
    }
}

fn ldc_type(insn: &ParsedInstruction, cp: &[CpInfo]) -> Result<FrameType, String> {
    let index = match insn.operand {
        Operand::U1(value) => value as u16,
        Operand::U2(value) => value,
        _ => return Err(format!("invalid ldc at {}", insn.offset)),
    };
    Ok(match cp.get(index as usize) {
        Some(CpInfo::Integer(_)) => FrameType::Integer,
        Some(CpInfo::Float(_)) => FrameType::Float,
        Some(CpInfo::Long(_)) => FrameType::Long,
        Some(CpInfo::Double(_)) => FrameType::Double,
        Some(CpInfo::String { .. }) => FrameType::Object("java/lang/String".to_string()),
        Some(CpInfo::Class { .. }) => FrameType::Object("java/lang/Class".to_string()),
        Some(CpInfo::MethodType { .. }) => {
            FrameType::Object("java/lang/invoke/MethodType".to_string())
        }
        Some(CpInfo::MethodHandle { .. }) => {
            FrameType::Object("java/lang/invoke/MethodHandle".to_string())
        }
        _ => FrameType::Top,
    })
}

fn field_type(insn: &ParsedInstruction, cp: &[CpInfo]) -> Result<FrameType, String> {
    let Operand::U2(index) = insn.operand else {
        return Err(format!("invalid field operand at {}", insn.offset));
    };
    let descriptor = cp_field_descriptor(cp, index)?;
    Ok(field_type_to_frame(parse_field_descriptor(descriptor)?))
}

fn method_type(
    insn: &ParsedInstruction,
    cp: &[CpInfo],
) -> Result<(Vec<FieldType>, Option<FrameType>, String, bool), String> {
    let index = match insn.operand {
        Operand::U2(value) | Operand::U2Extra2(value) => value,
        _ => return Err(format!("invalid method operand at {}", insn.offset)),
    };
    let (owner, descriptor, name) = cp_method_descriptor(cp, index, insn.opcode)?;
    let (args, ret) = parse_method_descriptor(descriptor)?;
    let ret_frame = match ret {
        FieldType::Void => None,
        other => Some(field_type_to_frame(other)),
    };
    Ok((args, ret_frame, owner.to_string(), name == "<init>"))
}

fn field_type_to_frame(field_type: FieldType) -> FrameType {
    match field_type {
        FieldType::Boolean
        | FieldType::Byte
        | FieldType::Char
        | FieldType::Short
        | FieldType::Int => FrameType::Integer,
        FieldType::Float => FrameType::Float,
        FieldType::Long => FrameType::Long,
        FieldType::Double => FrameType::Double,
        FieldType::Object(name) => FrameType::Object(name),
        FieldType::Array(desc) => FrameType::Object(desc),
        FieldType::Void => FrameType::Top,
    }
}

fn newarray_descriptor(atype: u8) -> Result<String, String> {
    Ok(match atype {
        4 => "[Z",
        5 => "[C",
        6 => "[F",
        7 => "[D",
        8 => "[B",
        9 => "[S",
        10 => "[I",
        11 => "[J",
        _ => return Err(format!("invalid newarray type {atype}")),
    }
    .to_string())
}

fn cp_class_name(cp: &[CpInfo], index: u16) -> Result<&str, String> {
    match cp.get(index as usize) {
        Some(CpInfo::Class { name_index }) => cp_utf8(cp, *name_index),
        _ => Err(format!("invalid Class constant pool index {index}")),
    }
}

fn cp_field_descriptor(cp: &[CpInfo], index: u16) -> Result<&str, String> {
    match cp.get(index as usize) {
        Some(CpInfo::Fieldref {
            name_and_type_index,
            ..
        }) => match cp.get(*name_and_type_index as usize) {
            Some(CpInfo::NameAndType {
                descriptor_index, ..
            }) => cp_utf8(cp, *descriptor_index),
            _ => Err(format!("invalid NameAndType index {name_and_type_index}")),
        },
        _ => Err(format!("invalid Fieldref index {index}")),
    }
}

fn cp_method_descriptor(
    cp: &[CpInfo],
    index: u16,
    opcode: u8,
) -> Result<(&str, &str, &str), String> {
    match cp.get(index as usize) {
        Some(CpInfo::Methodref {
            class_index,
            name_and_type_index,
        })
        | Some(CpInfo::InterfaceMethodref {
            class_index,
            name_and_type_index,
        }) => {
            let owner = cp_class_name(cp, *class_index)?;
            match cp.get(*name_and_type_index as usize) {
                Some(CpInfo::NameAndType {
                    name_index,
                    descriptor_index,
                }) => Ok((
                    owner,
                    cp_utf8(cp, *descriptor_index)?,
                    cp_utf8(cp, *name_index)?,
                )),
                _ => Err(format!("invalid NameAndType index {name_and_type_index}")),
            }
        }
        Some(CpInfo::InvokeDynamic {
            name_and_type_index,
            ..
        }) if opcode == opcodes::INVOKEDYNAMIC => match cp.get(*name_and_type_index as usize) {
            Some(CpInfo::NameAndType {
                name_index,
                descriptor_index,
            }) => Ok((
                "java/lang/Object",
                cp_utf8(cp, *descriptor_index)?,
                cp_utf8(cp, *name_index)?,
            )),
            _ => Err(format!("invalid NameAndType index {name_and_type_index}")),
        },
        _ => Err(format!("invalid Methodref index {index}")),
    }
}

fn cp_utf8(cp: &[CpInfo], index: u16) -> Result<&str, String> {
    match cp.get(index as usize) {
        Some(CpInfo::Utf8(value)) => Ok(value.as_str()),
        _ => Err(format!("invalid UTF-8 constant pool index {index}")),
    }
}

#[derive(Debug, Clone)]
enum FieldType {
    Boolean,
    Byte,
    Char,
    Short,
    Int,
    Float,
    Long,
    Double,
    Object(String),
    Array(String),
    Void,
}

fn parse_field_descriptor(desc: &str) -> Result<FieldType, String> {
    let mut chars = desc.chars().peekable();
    parse_field_type(&mut chars)
}

fn parse_method_descriptor(desc: &str) -> Result<(Vec<FieldType>, FieldType), String> {
    let mut chars = desc.chars().peekable();
    if chars.next() != Some('(') {
        return Err(format!("bad method descriptor: {desc}"));
    }
    let mut params = Vec::new();
    while let Some(&ch) = chars.peek() {
        if ch == ')' {
            chars.next();
            break;
        }
        params.push(parse_field_type(&mut chars)?);
    }
    let ret = match chars.peek() {
        Some('V') => {
            chars.next();
            FieldType::Void
        }
        _ => parse_field_type(&mut chars)?,
    };
    Ok((params, ret))
}

fn parse_field_type<I: Iterator<Item = char>>(
    chars: &mut std::iter::Peekable<I>,
) -> Result<FieldType, String> {
    match chars.next() {
        Some('Z') => Ok(FieldType::Boolean),
        Some('B') => Ok(FieldType::Byte),
        Some('C') => Ok(FieldType::Char),
        Some('S') => Ok(FieldType::Short),
        Some('I') => Ok(FieldType::Int),
        Some('F') => Ok(FieldType::Float),
        Some('J') => Ok(FieldType::Long),
        Some('D') => Ok(FieldType::Double),
        Some('L') => {
            let mut name = String::new();
            for ch in chars.by_ref() {
                if ch == ';' {
                    break;
                }
                name.push(ch);
            }
            Ok(FieldType::Object(name))
        }
        Some('[') => {
            let mut desc = String::from("[");
            match parse_field_type(chars)? {
                FieldType::Object(name) => {
                    desc.push('L');
                    desc.push_str(&name);
                    desc.push(';');
                }
                FieldType::Boolean => desc.push('Z'),
                FieldType::Byte => desc.push('B'),
                FieldType::Char => desc.push('C'),
                FieldType::Short => desc.push('S'),
                FieldType::Int => desc.push('I'),
                FieldType::Float => desc.push('F'),
                FieldType::Long => desc.push('J'),
                FieldType::Double => desc.push('D'),
                FieldType::Void => {}
                FieldType::Array(inner) => desc.push_str(&inner),
            }
            Ok(FieldType::Array(desc))
        }
        other => Err(format!("bad field descriptor char: {other:?}")),
    }
}

#[derive(Debug, Clone)]
struct ParsedInstruction {
    offset: u16,
    opcode: u8,
    operand: Operand,
}

#[derive(Debug, Clone)]
enum Operand {
    None,
    U1(u8),
    U2(u16),
    U2Extra2(u16),
    Jump(i16),
    JumpWide(i32),
    TableSwitch {
        default_offset: i32,
        offsets: Vec<i32>,
    },
    LookupSwitch {
        default_offset: i32,
        pairs: Vec<(i32, i32)>,
    },
    MultiANewArray {
        index: u16,
        dims: u8,
    },
    Wide {
        opcode: u8,
        index: u16,
    },
}

fn instruction_successors(insn: &ParsedInstruction) -> Vec<u16> {
    let mut successors = Vec::new();
    let next_offset = insn.offset.saturating_add(instruction_length(insn) as u16);
    match insn.opcode {
        opcodes::GOTO | opcodes::GOTO_W => {
            if let Some(target) = jump_target(insn) {
                successors.push(target);
            }
        }
        opcodes::JSR | opcodes::JSR_W => {
            if let Some(target) = jump_target(insn) {
                successors.push(target);
            }
            successors.push(next_offset);
        }
        opcodes::IFEQ..=opcodes::IF_ACMPNE | opcodes::IFNULL | opcodes::IFNONNULL => {
            if let Some(target) = jump_target(insn) {
                successors.push(target);
            }
            successors.push(next_offset);
        }
        opcodes::TABLESWITCH => {
            if let Operand::TableSwitch {
                default_offset,
                offsets,
            } = &insn.operand
            {
                successors.push((insn.offset as i32 + default_offset) as u16);
                for offset in offsets {
                    successors.push((insn.offset as i32 + *offset) as u16);
                }
            }
        }
        opcodes::LOOKUPSWITCH => {
            if let Operand::LookupSwitch {
                default_offset,
                pairs,
            } = &insn.operand
            {
                successors.push((insn.offset as i32 + default_offset) as u16);
                for (_, offset) in pairs {
                    successors.push((insn.offset as i32 + *offset) as u16);
                }
            }
        }
        opcodes::IRETURN..=opcodes::RETURN | opcodes::ATHROW => {}
        _ => {
            if next_offset != insn.offset {
                successors.push(next_offset);
            }
        }
    }
    successors
}

fn jump_target(insn: &ParsedInstruction) -> Option<u16> {
    match insn.operand {
        Operand::Jump(offset) => Some((insn.offset as i32 + offset as i32) as u16),
        Operand::JumpWide(offset) => Some((insn.offset as i32 + offset) as u16),
        _ => None,
    }
}

fn instruction_length(insn: &ParsedInstruction) -> usize {
    match &insn.operand {
        Operand::None => 1,
        Operand::U1(_) => 2,
        Operand::U2(_) | Operand::Jump(_) => 3,
        Operand::U2Extra2(_) | Operand::JumpWide(_) => 5,
        Operand::MultiANewArray { .. } => 4,
        Operand::Wide { opcode, .. } => {
            if *opcode == opcodes::IINC {
                6
            } else {
                4
            }
        }
        Operand::TableSwitch { offsets, .. } => {
            1 + switch_padding(insn.offset) + 12 + offsets.len() * 4
        }
        Operand::LookupSwitch { pairs, .. } => {
            1 + switch_padding(insn.offset) + 8 + pairs.len() * 8
        }
    }
}

fn switch_padding(offset: u16) -> usize {
    (4 - ((offset as usize + 1) % 4)) % 4
}

fn parse_instructions(code: &[u8]) -> Result<Vec<ParsedInstruction>, String> {
    let mut insns = Vec::new();
    let mut pos = 0usize;
    while pos < code.len() {
        let offset = pos as u16;
        let opcode = code[pos];
        pos += 1;
        let operand = match opcode {
            opcodes::BIPUSH | opcodes::NEWARRAY | opcodes::LDC => {
                Operand::U1(read_u1(code, &mut pos)?)
            }
            opcodes::SIPUSH | opcodes::LDC_W | opcodes::LDC2_W => {
                Operand::U2(read_u2(code, &mut pos)?)
            }
            opcodes::ILOAD..=opcodes::ALOAD | opcodes::ISTORE..=opcodes::ASTORE | opcodes::RET => {
                Operand::U1(read_u1(code, &mut pos)?)
            }
            opcodes::IINC => {
                let _ = read_u1(code, &mut pos)?;
                let _ = read_u1(code, &mut pos)?;
                Operand::U2(0)
            }
            opcodes::IFEQ..=opcodes::JSR | opcodes::IFNULL | opcodes::IFNONNULL => {
                Operand::Jump(read_i2(code, &mut pos)?)
            }
            opcodes::GOTO_W | opcodes::JSR_W => Operand::JumpWide(read_i4(code, &mut pos)?),
            opcodes::TABLESWITCH => {
                pos += (4 - (pos % 4)) % 4;
                let default_offset = read_i4(code, &mut pos)?;
                let low = read_i4(code, &mut pos)?;
                let high = read_i4(code, &mut pos)?;
                let count = if high < low {
                    0
                } else {
                    (high - low + 1) as usize
                };
                let mut offsets = Vec::with_capacity(count);
                for _ in 0..count {
                    offsets.push(read_i4(code, &mut pos)?);
                }
                Operand::TableSwitch {
                    default_offset,
                    offsets,
                }
            }
            opcodes::LOOKUPSWITCH => {
                pos += (4 - (pos % 4)) % 4;
                let default_offset = read_i4(code, &mut pos)?;
                let npairs = read_i4(code, &mut pos)? as usize;
                let mut pairs = Vec::with_capacity(npairs);
                for _ in 0..npairs {
                    let key = read_i4(code, &mut pos)?;
                    let value = read_i4(code, &mut pos)?;
                    pairs.push((key, value));
                }
                Operand::LookupSwitch {
                    default_offset,
                    pairs,
                }
            }
            opcodes::GETSTATIC..=opcodes::INVOKESTATIC
            | opcodes::NEW
            | opcodes::ANEWARRAY
            | opcodes::CHECKCAST
            | opcodes::INSTANCEOF => Operand::U2(read_u2(code, &mut pos)?),
            opcodes::INVOKEINTERFACE => {
                let index = read_u2(code, &mut pos)?;
                let _ = read_u1(code, &mut pos)?;
                let _ = read_u1(code, &mut pos)?;
                Operand::U2Extra2(index)
            }
            opcodes::INVOKEDYNAMIC => {
                let index = read_u2(code, &mut pos)?;
                let _ = read_u2(code, &mut pos)?;
                Operand::U2Extra2(index)
            }
            opcodes::WIDE => {
                let wide_opcode = read_u1(code, &mut pos)?;
                let index = read_u2(code, &mut pos)?;
                if wide_opcode == opcodes::IINC {
                    let _ = read_u2(code, &mut pos)?;
                }
                Operand::Wide {
                    opcode: wide_opcode,
                    index,
                }
            }
            opcodes::MULTIANEWARRAY => {
                let index = read_u2(code, &mut pos)?;
                let dims = read_u1(code, &mut pos)?;
                Operand::MultiANewArray { index, dims }
            }
            _ => Operand::None,
        };
        insns.push(ParsedInstruction {
            offset,
            opcode,
            operand,
        });
    }
    Ok(insns)
}

fn read_u1(code: &[u8], pos: &mut usize) -> Result<u8, String> {
    let &value = code.get(*pos).ok_or_else(|| "unexpected eof".to_string())?;
    *pos += 1;
    Ok(value)
}

fn read_u2(code: &[u8], pos: &mut usize) -> Result<u16, String> {
    let slice = code
        .get(*pos..*pos + 2)
        .ok_or_else(|| "unexpected eof".to_string())?;
    *pos += 2;
    Ok(u16::from_be_bytes([slice[0], slice[1]]))
}

fn read_i2(code: &[u8], pos: &mut usize) -> Result<i16, String> {
    Ok(read_u2(code, pos)? as i16)
}

fn read_i4(code: &[u8], pos: &mut usize) -> Result<i32, String> {
    let slice = code
        .get(*pos..*pos + 4)
        .ok_or_else(|| "unexpected eof".to_string())?;
    *pos += 4;
    Ok(i32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[cfg(test)]
mod frame_join_regression {
    use super::*;

    #[test]
    fn null_reference_joins_and_missing_locals_reach_a_fixed_point() {
        let catalog = ClassCatalog::default();
        let reference = FrameType::Object("java/lang/String".to_owned());
        let left = FrameState { locals: vec![reference.clone(), FrameType::Long, FrameType::Top], stack: vec![FrameType::Null] };
        let right = FrameState { locals: vec![FrameType::Null, FrameType::Long, FrameType::Top, FrameType::Integer], stack: vec![reference.clone()] };
        let original_left = left.clone();
        let original_right = right.clone();
        let joined = merge_frame(&left, Some(&right), &catalog).unwrap();
        assert_eq!(joined, FrameState { locals: vec![reference.clone(), FrameType::Long, FrameType::Top, FrameType::Top], stack: vec![reference] });
        assert!(merge_frame(&right, Some(&joined), &catalog).is_none());
        assert!(merge_frame(&joined, Some(&joined), &catalog).is_none());
        assert_eq!(left, original_left);
        assert_eq!(right, original_right);
    }

    #[test]
    fn different_uninitialized_allocation_sites_remain_distinct_at_joins() {
        let catalog = ClassCatalog::default();
        let left = FrameState { locals: vec![FrameType::UninitializedThis], stack: vec![FrameType::Uninitialized(11)] };
        let right = FrameState { locals: vec![FrameType::Object("p/Constructed".to_owned())], stack: vec![FrameType::Uninitialized(22)] };
        assert_eq!(merge_frame(&left, Some(&right), &catalog), Some(FrameState {
            locals: vec![FrameType::Object("java/lang/Object".to_owned())], stack: vec![FrameType::Top],
        }));
        assert!(merge_frame(&left, Some(&left), &catalog).is_none());
    }
}
