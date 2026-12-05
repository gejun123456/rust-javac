use crate::classfile::{ACC_ENUM, ACC_FINAL, ACC_STATIC, ACC_SYNTHETIC, ClassFileWriter, Label};
use crate::hir::{TypeDecl, TypeDeclKind};
use rust_asm::opcodes;
use std::collections::HashMap;

pub(crate) struct EnumDispatch {
    pub cache: Option<(String, String)>,
    pub keys: Vec<i32>,
}

struct RuntimeMap {
    owner: String,
    field: String,
    constants: Vec<String>,
}

pub(crate) struct EnumMaps {
    owned: HashMap<String, Vec<String>>,
    runtime: Vec<RuntimeMap>,
}

impl EnumMaps {
    pub(crate) fn new(root: &TypeDecl) -> Self {
        fn collect(decl: &TypeDecl, owned: &mut HashMap<String, Vec<String>>) {
            if decl.kind == TypeDeclKind::Enum {
                owned.insert(
                    decl.name.to_string(),
                    decl.fields
                        .iter()
                        .filter(|field| field.access_flags & ACC_ENUM != 0)
                        .map(|field| field.name.to_string())
                        .collect(),
                );
            }
            for inner in &decl.inner_types {
                collect(inner, owned);
            }
        }
        let mut owned = HashMap::new();
        collect(root, &mut owned);
        Self {
            owned,
            runtime: Vec::new(),
        }
    }

    pub(crate) fn ordinals(&self, owner: &str, constants: &[String]) -> Option<Vec<i32>> {
        let names = self.owned.get(owner)?;
        constants
            .iter()
            .map(|name| {
                names
                    .iter()
                    .position(|candidate| candidate == name)
                    .map(|index| index as i32)
            })
            .collect()
    }

    pub(crate) fn request(
        &mut self,
        helper: &str,
        owner: &str,
        constants: &[String],
    ) -> EnumDispatch {
        let index = self
            .runtime
            .iter()
            .position(|map| map.owner == owner)
            .unwrap_or_else(|| {
                self.runtime.push(RuntimeMap {
                    owner: owner.to_owned(),
                    field: format!("$SwitchMap${}", owner.replace('/', "$")),
                    constants: Vec::new(),
                });
                self.runtime.len() - 1
            });
        let map = &mut self.runtime[index];
        let keys = constants
            .iter()
            .map(|name| {
                let index = map
                    .constants
                    .iter()
                    .position(|candidate| candidate == name)
                    .unwrap_or_else(|| {
                        map.constants.push(name.clone());
                        map.constants.len() - 1
                    });
                index as i32 + 1
            })
            .collect();
        EnumDispatch {
            cache: Some((helper.to_owned(), map.field.clone())),
            keys,
        }
    }

    pub(crate) fn is_empty(&self) -> bool { self.runtime.is_empty() }

    pub(crate) fn emit_fields(&self, writer: &mut ClassFileWriter) {
        for map in &self.runtime {
            writer
                .visit_field(ACC_STATIC | ACC_FINAL | ACC_SYNTHETIC, &map.field, "[I")
                .visit_end(writer);
        }
    }

    pub(crate) fn emit_initializer(&self, mw: &mut crate::classfile::MethodWriter, helper: &str) {
        for map in &self.runtime {
            mw.visit_method_insn(
                opcodes::INVOKESTATIC,
                &map.owner,
                "values",
                &format!("()[L{};", map.owner),
                false,
            );
            mw.visit_insn(opcodes::ARRAYLENGTH);
            mw.visit_new_array(10);
            mw.visit_field_insn(opcodes::PUTSTATIC, helper, &map.field, "[I");
            for (index, name) in map.constants.iter().enumerate() {
                let start = Label::new();
                let end = Label::new();
                let handler = Label::new();
                let next = Label::new();
                mw.visit_label(start);
                mw.visit_field_insn(opcodes::GETSTATIC, helper, &map.field, "[I");
                mw.visit_field_insn(
                    opcodes::GETSTATIC,
                    &map.owner,
                    name,
                    &format!("L{};", map.owner),
                );
                mw.visit_method_insn(
                    opcodes::INVOKEVIRTUAL,
                    "java/lang/Enum",
                    "ordinal",
                    "()I",
                    false,
                );
                mw.visit_ldc_insn_int(index as i32 + 1);
                mw.visit_insn(opcodes::IASTORE);
                mw.visit_label(end);
                mw.visit_jump_insn(opcodes::GOTO, next);
                mw.visit_label(handler);
                mw.visit_insn(opcodes::POP);
                mw.visit_label(next);
                mw.visit_try_catch_block(start, end, handler, Some("java/lang/NoSuchFieldError"));
            }
        }
    }
}
