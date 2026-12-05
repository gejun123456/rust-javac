"""Compare JVM class metadata, resolving constant-pool indices to values.

Code, constant-pool ordering and debugging tables are deliberately excluded.
A zero difference is a metadata comparison, not a proof of behavior equivalence.
"""
import argparse
import collections
import fnmatch
import html
import json
from pathlib import Path
import sys
import zipfile


class Reader:
    def __init__(self, data):
        self.data, self.pos = data, 0

    def take(self, size):
        result = self.data[self.pos:self.pos + size]
        if len(result) != size:
            raise ValueError("truncated class file")
        self.pos += size
        return result

    def u1(self): return self.take(1)[0]
    def u2(self): return int.from_bytes(self.take(2), "big")
    def u4(self): return int.from_bytes(self.take(4), "big")


def read_class(path):
    r = Reader(path if isinstance(path, bytes) else path.read_bytes())
    if r.u4() != 0xcafebabe:
        raise ValueError("invalid class file magic")
    minor, major = r.u2(), r.u2()
    cp = [None] * r.u2()
    i = 1
    while i < len(cp):
        tag = r.u1()
        if tag == 1:
            # Modified UTF-8, with surrogate pairs combined for JSON output.
            raw = r.take(r.u2()).replace(b"\xc0\x80", b"\0")
            cp[i] = raw.decode("utf-8", "surrogatepass").encode("utf-16", "surrogatepass").decode("utf-16", "surrogatepass")
        elif tag in (3, 4, 5, 6):
            raw = r.take(8 if tag in (5, 6) else 4)
            cp[i] = (tag, raw.hex())  # preserves NaN and negative zero
        elif tag in (7, 8, 16, 19, 20): cp[i] = (tag, r.u2())
        elif tag in (9, 10, 11, 12, 17, 18): cp[i] = (tag, r.u2(), r.u2())
        elif tag == 15: cp[i] = (tag, r.u1(), r.u2())
        else: raise ValueError(f"unknown cp tag {tag}")
        i += 2 if tag in (5, 6) else 1

    def value(index):
        if index == 0: return None
        v = cp[index]
        if isinstance(v, tuple) and v[0] in (7, 8, 19, 20): return value(v[1])
        return v

    def annotation(a):
        descriptor = value(a.u2())
        elements = sorted((value(a.u2()), element(a)) for _ in range(a.u2()))
        return [descriptor, elements]

    def element(a):
        tag = chr(a.u1())
        if tag == "e": return [tag, value(a.u2()), value(a.u2())]
        if tag == "@": return [tag, annotation(a)]
        if tag == "[": return [tag, [element(a) for _ in range(a.u2())]]
        return [tag, value(a.u2())]

    def type_annotation(a):
        # JVMS 4.7.20.1: target_info has a different layout per target_type.
        target_type = a.u1()
        if target_type in (0x00, 0x01, 0x16): target = [a.u1()]
        elif target_type in (0x10, 0x17, 0x42, 0x43, 0x44, 0x45, 0x46): target = [a.u2()]
        elif target_type in (0x11, 0x12): target = [a.u1(), a.u1()]
        elif target_type in (0x13, 0x14, 0x15): target = []
        elif target_type in (0x40, 0x41): target = [[a.u2(), a.u2(), a.u2()] for _ in range(a.u2())]
        elif 0x47 <= target_type <= 0x4b: target = [a.u2(), a.u1()]
        else: raise ValueError(f"unknown type annotation target {target_type:#x}")
        path = [[a.u1(), a.u1()] for _ in range(a.u1())]
        return {"target_type": target_type, "target": target, "path": path, "annotation": annotation(a)}

    def module(a):
        name, flags, version = value(a.u2()), a.u2(), value(a.u2())
        requires = sorted([[value(a.u2()), a.u2(), value(a.u2())] for _ in range(a.u2())], key=repr)
        def exports_or_opens():
            entries = []
            for _ in range(a.u2()):
                package, flags = value(a.u2()), a.u2()
                entries.append([package, flags, sorted(value(a.u2()) for _ in range(a.u2()))])
            return sorted(entries, key=repr)
        exports, opens = exports_or_opens(), exports_or_opens()
        uses = sorted(value(a.u2()) for _ in range(a.u2()))
        provides = []
        for _ in range(a.u2()):
            service = value(a.u2())
            # Provider order can determine service discovery order.
            provides.append([service, [value(a.u2()) for _ in range(a.u2())]])
        return {"name": name, "flags": flags, "version": version, "requires": requires,
                "exports": exports, "opens": opens, "uses": uses, "provides": sorted(provides, key=repr)}

    def attributes(reader):
        result = {}
        for _ in range(reader.u2()):
            name = value(reader.u2())
            raw = reader.take(reader.u4())
            a = Reader(raw)
            if name in ("Code", "SourceFile", "SourceDebugExtension"): continue
            if name in ("Signature", "ConstantValue", "NestHost"):
                v = value(a.u2())
            elif name in ("Exceptions", "NestMembers", "PermittedSubclasses"):
                v = sorted(value(a.u2()) for _ in range(a.u2()))
            elif name in ("RuntimeVisibleAnnotations", "RuntimeInvisibleAnnotations"):
                v = sorted([annotation(a) for _ in range(a.u2())], key=repr)
            elif name in ("RuntimeVisibleParameterAnnotations", "RuntimeInvisibleParameterAnnotations"):
                v = [sorted([annotation(a) for _ in range(a.u2())], key=repr) for _ in range(a.u1())]
            elif name in ("RuntimeVisibleTypeAnnotations", "RuntimeInvisibleTypeAnnotations"):
                v = sorted([type_annotation(a) for _ in range(a.u2())], key=repr)
            elif name == "AnnotationDefault": v = element(a)
            elif name == "InnerClasses":
                v = sorted([[value(a.u2()), value(a.u2()), value(a.u2()), a.u2()] for _ in range(a.u2())], key=repr)
            elif name == "EnclosingMethod":
                owner, method = value(a.u2()), cp[a.u2()]
                v = [owner, [value(x) for x in method[1:]] if method else None]
            elif name == "MethodParameters":
                v = [[value(a.u2()), a.u2()] for _ in range(a.u1())]
            elif name == "Record":
                # Record component order determines its canonical constructor.
                v = [{"name": value(a.u2()), "descriptor": value(a.u2()), "attributes": attributes(a)} for _ in range(a.u2())]
            elif name in ("Synthetic", "Deprecated"):
                v = True
            elif name == "Module": v = module(a)
            elif name == "ModulePackages": v = sorted(value(a.u2()) for _ in range(a.u2()))
            elif name == "ModuleMainClass": v = value(a.u2())
            elif name == "BootstrapMethods": continue  # implementation of code
            else:
                # Never equate opaque attributes just because lengths match.
                # CP indices cannot be normalized without knowing the layout.
                v = {"unparsed_attribute_hex": raw.hex()}
                a.pos = len(raw)
            if a.pos != len(raw): raise ValueError(f"invalid length for {name}")
            if name in result: raise ValueError(f"duplicate attribute {name}")
            result[name] = v
        return result

    flags, name, parent = r.u2(), value(r.u2()), value(r.u2())
    interfaces = sorted(value(r.u2()) for _ in range(r.u2()))

    def members():
        result = {}
        for _ in range(r.u2()):
            flags, name, desc = r.u2(), value(r.u2()), value(r.u2())
            key = name + desc
            if key in result: raise ValueError(f"duplicate member {key}")
            result[key] = {"flags": flags, "attributes": attributes(r)}
        return result

    fields, methods = members(), members()
    attrs = attributes(r)
    if r.pos != len(r.data): raise ValueError("trailing bytes after class file")
    return {"version": [major, minor], "flags": flags, "name": name, "super": parent,
            "interfaces": interfaces, "fields": fields, "methods": methods, "attributes": attrs}


def class_inputs(path):
    path = Path(path)
    if path.is_dir():
        result = {p.relative_to(path).as_posix(): p for p in path.rglob("*.class")}
    elif path.is_file() and path.suffix.lower() == ".class":
        result = {read_class(path)["name"] + ".class": path}
    elif path.is_file() and path.suffix.lower() in (".jar", ".zip"):
        result = {}
        with zipfile.ZipFile(path) as archive:
            for entry in archive.infolist():
                if entry.is_dir() or not entry.filename.endswith(".class"): continue
                if entry.filename in result: raise ValueError(f"duplicate archive entry {entry.filename}")
                result[entry.filename] = archive.read(entry)
    else:
        raise ValueError(f"expected class directory, .class, or .jar: {path}")
    if not result: raise ValueError(f"no class files in {path}")
    return result


def difference_category(path):
    if any("Annotations" in part or part == "AnnotationDefault" for part in path): return "annotations"
    if "Signature" in path: return "generics"
    if "ConstantValue" in path: return "constants"
    if any(part in ("InnerClasses", "EnclosingMethod", "NestHost", "NestMembers") for part in path): return "nesting"
    if "MethodParameters" in path: return "parameters"
    if "Record" in path or "PermittedSubclasses" in path: return "type_structure"
    if "flags" in path: return "access_flags"
    if path[0] in ("fields", "methods"): return "members"
    return "class_structure"


def flatten_changes(left, right, path=()):
    if left == right: return
    if isinstance(left, dict) and isinstance(right, dict):
        for key in sorted(left.keys() | right.keys()):
            if key not in left or key not in right:
                yield path + (key,), left.get(key), right.get(key)
            else: yield from flatten_changes(left[key], right[key], path + (key,))
    else:
        # Arrays retain meaningful order (parameters, record components, etc.).
        yield path, left, right


def opaque_attributes(value, path=()):
    if isinstance(value, dict):
        if "unparsed_attribute_hex" in value: yield "/".join(path)
        for key, child in value.items(): yield from opaque_attributes(child, path + (key,))
    elif isinstance(value, list):
        for index, child in enumerate(value): yield from opaque_attributes(child, path + (str(index),))


def compare(reference, actual, *, class_patterns=(), ignored_attributes=()):
    reference, actual = Path(reference), Path(actual)
    refs, ours = class_inputs(reference), class_inputs(actual)
    def included(name):
        return not class_patterns or any(fnmatch.fnmatchcase(name, pattern) for pattern in class_patterns)
    refs = {name: path for name, path in refs.items() if included(name)}
    ours = {name: path for name, path in ours.items() if included(name)}
    if not refs and not ours: raise ValueError("class filter matched no class files")
    differences, counts = {}, collections.Counter()
    entries, opaque = [], []
    def remove_ignored(value):
        if isinstance(value, dict):
            for key, child in value.items():
                if key == "attributes":
                    for name in ignored_attributes: child.pop(name, None)
                remove_ignored(child)
        elif isinstance(value, list):
            for child in value: remove_ignored(child)
    for name in sorted(refs.keys() & ours.keys()):
        left, right = read_class(refs[name]), read_class(ours[name])
        remove_ignored(left)
        remove_ignored(right)
        for side, value_ in [("reference", left), ("actual", right)]:
            opaque.extend({"class": name, "side": side, "path": path} for path in opaque_attributes(value_))
        for path, expected, got in flatten_changes(left, right):
            member = None
            if path[0] in ("fields", "methods") and len(path) > 1:
                member = left[path[0]].get(path[1]) or right[path[0]].get(path[1])
            entries.append({"class": name, "path": list(path), "category": difference_category(path),
                            "synthetic_member": bool(member and member["flags"] & 0x1000),
                            "reference": expected, "actual": got})
        delta = {}
        for section in left:
            if left[section] == right[section]: continue
            counts[section] += 1
            if isinstance(left[section], dict):
                delta[section] = {k: {"javac": left[section].get(k), "rust": right[section].get(k)}
                    for k in sorted(left[section].keys() | right[section].keys())
                    if left[section].get(k) != right[section].get(k)}
            else: delta[section] = {"javac": left[section], "rust": right[section]}
        if delta: differences[name] = delta
    categories = {}
    for category in sorted({entry["category"] for entry in entries}):
        grouped = [entry for entry in entries if entry["category"] == category]
        categories[category] = {"changes": len(grouped), "classes": len({entry["class"] for entry in grouped}),
                                "synthetic_member_changes": sum(entry["synthetic_member"] for entry in grouped)}
    return {"schema_version": 2, "mode": "metadata", "reference": str(reference.resolve()), "actual": str(actual.resolve()),
            "reference_classes": len(refs), "actual_classes": len(ours),
            "missing_classes": sorted(refs.keys() - ours.keys()), "extra_classes": sorted(ours.keys() - refs.keys()),
            "classes_with_metadata_differences": len(differences), "difference_sections": dict(counts),
            "difference_categories": categories, "changes": entries, "opaque_attributes": opaque,
            "coverage_complete": not opaque,
            "options": {"class_patterns": list(class_patterns), "ignored_attributes": list(ignored_attributes)},
            "excluded_by_design": ["Code (including instructions and stack maps)", "BootstrapMethods", "SourceFile", "SourceDebugExtension", "constant-pool ordering"],
            "differences": differences}


def write_html(report, output):
    escape = lambda value: html.escape(str(value))
    details = []
    for name in sorted(report["differences"]):
        entries = [entry for entry in report["changes"] if entry["class"] == name]
        rows = []
        for entry in entries:
            render = lambda value: escape(json.dumps(value, ensure_ascii=True, indent=2))
            rows.append(f'<tr><td>{escape(entry["category"])}<br><code>{escape(" / ".join(entry["path"]))}</code>'
                        f'{"<br>synthetic member" if entry["synthetic_member"] else ""}</td>'
                        f'<td><pre>{render(entry["reference"])}</pre></td><td><pre>{render(entry["actual"])}</pre></td></tr>')
        details.append(f'<details><summary>{escape(name)} · {len(entries)} changes</summary>'
                       f'<table><tr><th>位置 / 分类</th><th>参考编译器</th><th>待检查编译器</th></tr>{"".join(rows)}</table></details>')
    categories = ''.join(f'<tr><td>{escape(name)}</td><td>{value["classes"]}</td><td>{value["changes"]}</td>'
                         f'<td>{value["synthetic_member_changes"]}</td></tr>' for name, value in report["difference_categories"].items())
    document = f'''<!doctype html><html lang="zh-CN"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Class Compare 元数据对比</title><style>body{{font:14px/1.65 system-ui,"Microsoft YaHei",sans-serif;margin:32px;color:#192b3a}}h1{{font-size:26px}}.note{{background:#fff5de;padding:14px}}table{{border-collapse:collapse;width:100%;margin:14px 0}}td,th{{border:1px solid #dce2e7;padding:9px;vertical-align:top;text-align:left}}th{{background:#eef3f7}}details{{border:1px solid #dce2e7;margin:10px 0;padding:12px}}summary{{cursor:pointer;font-weight:600;overflow-wrap:anywhere}}pre{{white-space:pre-wrap;overflow-wrap:anywhere;margin:0;max-height:420px;overflow:auto;font-size:12px}}code{{overflow-wrap:anywhere}}input{{padding:10px;width:min(100%,700px);font:inherit}}</style>
<h1>Class Compare · 元数据自动对比</h1><p>参考：<code>{escape(report["reference"])}</code><br>实际：<code>{escape(report["actual"])}</code></p>
<p>类数量 {report["reference_classes"]} / {report["actual_classes"]}；存在元数据差异的类 {report["classes_with_metadata_differences"]}；属性级变化 {len(report["changes"])}。</p>
<p class="note">本工具比较可观察元数据，不证明程序行为等价。合成成员变化已标注，是否影响运行仍需测试判断。未解析属性：{len(report["opaque_attributes"])}。方法指令、栈映射和调试信息未参与比较。</p>
<p>缺失类：<code>{escape(report["missing_classes"])}</code><br>额外类：<code>{escape(report["extra_classes"])}</code><br>显式忽略的属性：<code>{escape(report["options"]["ignored_attributes"])}</code></p>
<table><tr><th>分类</th><th>类数</th><th>变化数</th><th>其中合成成员变化数</th></tr>{categories}</table>
<input id="filter" placeholder="按类名、属性或分类筛选" aria-label="筛选差异"><section id="details">{"".join(details)}</section>
<script>document.getElementById('filter').addEventListener('input',function(){{const q=this.value.toLowerCase();document.querySelectorAll('details').forEach(d=>d.hidden=!d.textContent.toLowerCase().includes(q));}});</script></html>'''
    output = Path(output)
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(document, encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference", type=Path)
    parser.add_argument("actual", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--html", type=Path, help="write a searchable HTML report")
    parser.add_argument("--class", dest="class_patterns", action="append", default=[], help="class path glob, repeatable")
    parser.add_argument("--ignore-attribute", action="append", default=[], help="explicitly ignore a named attribute")
    parser.add_argument("--fail-on-difference", action="store_true", help="exit 1 for any metadata or class inventory difference")
    parser.add_argument("--fail-on-unparsed", action="store_true", help="exit 2 if any attribute is opaque")
    args = parser.parse_args()
    try:
        report = compare(args.reference, args.actual, class_patterns=args.class_patterns, ignored_attributes=args.ignore_attribute)
    except (ValueError, OSError, UnicodeError, zipfile.BadZipFile) as error:
        parser.error(str(error))
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, ensure_ascii=True, indent=2), encoding="utf-8")
    if args.html: write_html(report, args.html)
    print(json.dumps({k: v for k, v in report.items() if k not in ("differences", "changes", "opaque_attributes")}, ensure_ascii=True, indent=2))
    if args.fail_on_unparsed and report["opaque_attributes"]: return 2
    if args.fail_on_difference and (report["differences"] or report["missing_classes"] or report["extra_classes"]): return 1
    return 0


if __name__ == "__main__": sys.exit(main())
