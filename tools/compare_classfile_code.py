"""Compare classfile code while ignoring CP/method order and verified stack maps.

Used only after both files pass the JVM verifier. Retain the complete constant
pool multiset (including unused class references), API metadata, bootstrap
methods, instructions, handlers, local/debug information and max stack/locals.
Unrecognized Code attributes stay opaque and must match exactly.
"""
from collections import Counter
from pathlib import Path
import struct

from compare_classfiles import Reader, read_class


def instruction_view(data, value):
    rows = []
    pc = 0
    cp_ops = set(range(0xb2, 0xbb)) | {0x13, 0x14, 0xbb, 0xbd, 0xc0, 0xc1, 0xc5}
    two = {0x10, 0x12, 0xa9, 0xbc} | set(range(0x15, 0x1a)) | set(range(0x36, 0x3b))
    three = {0x11, 0x13, 0x14, 0x84, 0xc0, 0xc1, 0xc6, 0xc7, 0xbb, 0xbd} | set(range(0x99, 0xa9)) | set(range(0xb2, 0xb9))
    while pc < len(data):
        op = data[pc]
        if op in (0xaa, 0xab):
            offset = (pc + 4) & ~3
            default = pc + struct.unpack_from(">i", data, offset)[0]
            if op == 0xaa:
                low, high = struct.unpack_from(">ii", data, offset + 4)
                count = high - low + 1
                if count < 0 or count > len(data) // 4: raise ValueError("invalid tableswitch")
                pairs = [(low + n, pc + struct.unpack_from(">i", data, offset + 12 + 4*n)[0]) for n in range(count)]
                size = offset + 12 + count * 4 - pc
            else:
                count = struct.unpack_from(">i", data, offset + 4)[0]
                if count < 0 or count > len(data) // 8: raise ValueError("invalid lookupswitch")
                pairs = [(key, pc + target) for key, target in
                         (struct.unpack_from(">ii", data, offset + 8 + 8*n) for n in range(count))]
                size = offset + 8 + count * 8 - pc
            arg = ("switch", default, pairs)
        else:
            size = (6 if data[pc + 1] == 0x84 else 4) if op == 0xc4 else (
                5 if op in (0xb9, 0xba, 0xc8, 0xc9) else 4 if op == 0xc5 else 3 if op in three else 2 if op in two else 1)
            raw = data[pc + 1:pc + size]
            if len(raw) != size - 1: raise ValueError("truncated instruction")
            if op == 0x12:
                arg = value(raw[0]); op = "ldc"
            elif op in cp_ops:
                arg = (value(int.from_bytes(raw[:2], "big")), raw[2:].hex())
                if op == 0x13: op = "ldc"; arg = arg[0]
            elif 0x99 <= op <= 0xa8 or op in (0xc6, 0xc7, 0xc8, 0xc9):
                arg = ("branch", pc + int.from_bytes(raw, "big", signed=True))
            else: arg = raw.hex()
        rows.append((pc, op, arg)); pc += size
    if pc != len(data): raise ValueError("invalid instruction boundary")
    offsets = {pc: n for n, (pc, _, _) in enumerate(rows)}
    offsets[len(data)] = len(rows)
    result = []
    for _, op, arg in rows:
        if isinstance(arg, tuple) and arg and arg[0] == "branch": arg = offsets[arg[1]]
        elif isinstance(arg, tuple) and arg and arg[0] == "switch":
            arg = (offsets[arg[1]], [(key, offsets[target]) for key, target in arg[2]])
        result.append((op, arg))
    return result, offsets


def read_code_class(path):
    data = Path(path).read_bytes()
    r = Reader(data)
    if r.u4() != 0xcafebabe: raise ValueError("invalid classfile")
    r.take(4)
    pool = [None] * r.u2()
    n = 1
    while n < len(pool):
        tag = r.u1()
        if tag == 1: item = (tag, r.take(r.u2()).hex())
        elif tag in (3, 4, 5, 6): item = (tag, r.take(8 if tag in (5, 6) else 4).hex())
        elif tag in (7, 8, 16, 19, 20): item = (tag, r.u2())
        elif tag in (9, 10, 11, 12, 17, 18): item = (tag, r.u2(), r.u2())
        elif tag == 15: item = (tag, r.u1(), r.u2())
        else: raise ValueError(f"unknown CP tag {tag}")
        pool[n] = item; n += 2 if tag in (5, 6) else 1

    def value(index):
        if index == 0: return None
        item = pool[index]; tag = item[0]
        if tag in (1, 3, 4, 5, 6): return item
        if tag in (7, 8, 16, 19, 20): return tag, value(item[1])
        if tag in (17, 18): return tag, item[1], value(item[2])
        if tag == 15: return tag, item[1], value(item[2])
        return tag, value(item[1]), value(item[2])

    def text(index):
        return bytes.fromhex(pool[index][1]).replace(b"\xc0\x80", b"\0").decode("utf-8", "surrogatepass")

    def attrs(reader):
        return [(text(reader.u2()), reader.take(reader.u4())) for _ in range(reader.u2())]

    r.take(6)
    interfaces = [value(r.u2()) for _ in range(r.u2())]
    fields = []
    for _ in range(r.u2()):
        flags, name, desc = r.u2(), text(r.u2()), text(r.u2())
        fields.append((flags, name, desc)); attrs(r)
    code = {}
    for _ in range(r.u2()):
        flags, name, desc = r.u2(), text(r.u2()), text(r.u2())
        for attribute, raw in attrs(r):
            if attribute != "Code": continue
            a = Reader(raw)
            stack, locals_ = a.u2(), a.u2()
            instructions, offsets = instruction_view(a.take(a.u4()), value)
            handlers = [(offsets[a.u2()], offsets[a.u2()], offsets[a.u2()], value(a.u2())) for _ in range(a.u2())]
            extra = {}
            for key, raw in attrs(a):
                q = Reader(raw)
                if key == "StackMapTable": continue  # Independently checked by -Xverify:all.
                if key == "LineNumberTable":
                    result = [(offsets[q.u2()], q.u2()) for _ in range(q.u2())]
                elif key in ("LocalVariableTable", "LocalVariableTypeTable"):
                    result = []
                    for _ in range(q.u2()):
                        start, length, var, ty, slot = q.u2(), q.u2(), text(q.u2()), text(q.u2()), q.u2()
                        result.append((offsets[start], offsets[start + length], var, ty, slot))
                else: result = raw.hex()
                extra[key] = result
            code[name + desc] = (flags, stack, locals_, instructions, handlers, extra)
    implementation = {}
    for key, raw in attrs(r):
        a = Reader(raw)
        if key == "BootstrapMethods":
            implementation[key] = [(value(a.u2()), [value(a.u2()) for _ in range(a.u2())]) for _ in range(a.u2())]
        elif key == "SourceFile": implementation[key] = text(a.u2())
        elif key == "SourceDebugExtension": implementation[key] = raw.hex()
    if r.pos != len(data): raise ValueError("trailing classfile data")
    return dict(metadata=read_class(data), field_order=fields, interface_order=interfaces,
                code=code, implementation=implementation,
                constant_pool=Counter(repr(value(i)) for i in range(1, len(pool)) if pool[i] is not None))


def compare_code(left, right):
    a, b = read_code_class(left), read_code_class(right)
    return dict(equivalent=a == b, changed_sections=[key for key in a if a[key] != b[key]],
                excluded=["constant-pool and method order", "StackMapTable; JVM verification required separately"])
