"""Run the supported standalone jtreg javac directives against both compilers.

This is an adapter, not the jtreg harness. Unsupported directives and incomplete
diagnostic checks are explicit statuses, never reported as full test passes.
"""
import argparse
import collections
from concurrent.futures import ThreadPoolExecutor, as_completed
import copy
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys
import time
from fetch_asmtools import default_destination as asmtools_destination, jar_metadata
from fetch_testng import default_destination as testng_destination, framework_metadata
import testng_support

ROOT = Path(__file__).resolve().parents[1]
LOCK = json.loads((ROOT / "fixtures/openjdk/upstream.json").read_text(encoding="utf-8"))
API_TEST = re.compile(r"javax\.tools|javax\.annotation\.processing|com\.sun\.tools|jdk\.test|\btoolbox\.|org\.(?:testng|junit)|\b(?:ToolProvider|JavacTool|JavacTask|JavaCompiler|ProcessBuilder)\b|\.exec\(")
ALLOWED_TAGS = {"test", "bug", "summary", "author", "compile", "run", "build", "clean", "key", "comment"}
CLASS_NAME = re.compile(r"(?:[^\W\d]|[$_])[\w$]*(?:\.(?:[^\W\d]|[$_])[\w$]*)*")
STDOUT_POLICY_PATH = ROOT / "fixtures/openjdk/runtime-output-policies.json"
STDOUT_POLICY_BYTES = STDOUT_POLICY_PATH.read_bytes()
STDOUT_POLICIES = json.loads(STDOUT_POLICY_BYTES)
STDOUT_POLICY_SHA256 = hashlib.sha256(STDOUT_POLICY_BYTES).hexdigest()
if STDOUT_POLICIES["upstream_commit"] != LOCK["commit"]:
    raise ValueError("runtime output policies belong to a different upstream revision")
if testng_support.POLICY["upstream_commit"] != LOCK["commit"]:
    raise ValueError("TestNG source roles belong to a different upstream revision")
CLASSFILE_POLICY_BYTES = (ROOT / "fixtures/openjdk/classfile-runtime-family.json").read_bytes()
CLASSFILE_POLICY = json.loads(CLASSFILE_POLICY_BYTES)
if CLASSFILE_POLICY["upstream_commit"] != LOCK["commit"]:
    raise ValueError("Classfile reader source roles belong to a different upstream revision")
RELEASE_COMPILE_POLICY_BYTES = (ROOT / "fixtures/openjdk/release-compile-family.json").read_bytes()
RELEASE_COMPILE_POLICY = json.loads(RELEASE_COMPILE_POLICY_BYTES)
if RELEASE_COMPILE_POLICY["upstream_commit"] != LOCK["commit"]:
    raise ValueError("Release compile source roles belong to a different upstream revision")


def release_compile_policy(case):
    policy = RELEASE_COMPILE_POLICY["cases"].get(case["id"])
    if not policy or policy["source_sha256"] != case.get("source_sha256"):
        return None
    source = Path(case["source"])
    if not source.is_file() or hashlib.sha256(source.read_bytes()).hexdigest() != policy["source_sha256"]:
        return None
    original_tags = list(tags_in_comments(source.read_text(encoding="utf-8")))
    ordinal = int(case["id"].rsplit("#", 1)[1]) - 1
    if ordinal >= len(original_tags) or case.get("tags") != original_tags[ordinal]:
        return None
    for name, sha in policy["diagnostic_references"].items():
        path = source.parent / name
        if not path.is_file() or hashlib.sha256(path.read_bytes()).hexdigest() != sha:
            return None
    return policy


def release_compile_source_roles(case, suite, sources):
    policy = release_compile_policy(case)
    if not policy:
        return None
    expected = {(suite / name).resolve(): sha for name, sha in policy["target_sources"].items()}
    actual = {Path(path).resolve() for path in sources}
    if actual != set(expected) or any(hashlib.sha256(path.read_bytes()).hexdigest() != expected[path] for path in actual):
        return None
    actions = [dict(action, sources=[str((suite / name).resolve()) for name in action["sources"]])
               for action in policy["actions"]]
    if case.get("actions") != actions:
        return None
    return {"schema": 1, "family": "reviewed_release_compile", "sources": [
        {"source": str(path), "source_sha256": expected[path], "role": "target_java_source"}
        for path in sorted(actual)]}


def classfile_runtime_policy(case):
    policy = CLASSFILE_POLICY["cases"].get(case["id"])
    if not policy or policy["source_sha256"] != case.get("source_sha256"):
        return None
    source = Path(case["source"])
    if not source.is_file() or hashlib.sha256(source.read_bytes()).hexdigest() != policy["source_sha256"]:
        return None
    modules = [item for tag, _, value in case["tags"] if tag == "modules" for item in value.split()]
    libraries = [item for tag, _, value in case["tags"] if tag == "library" for item in value.split()]
    if sorted(modules) != sorted(policy["module_exports"]) or sorted(libraries) != sorted(policy["unused_libraries"]):
        return None
    return policy


def classfile_source_roles(case, suite, sources):
    policy = classfile_runtime_policy(case)
    if not policy:
        return None
    expected = {(suite / name).resolve(): sha for name, sha in policy["target_sources"].items()}
    actual = {Path(path).resolve() for path in sources}
    if actual != set(expected) or any(hashlib.sha256(path.read_bytes()).hexdigest() != expected[path] for path in actual):
        return None
    main_action = {"kind": "run", "main": policy["main"], "args": []}
    actions = [dict(action, **({"sources": [str((suite / name).resolve()) for name in action["sources"]]}
                              if "sources" in action else {}))
               for action in policy.get("actions", [main_action])]
    first_non_clean = next((index for index, action in enumerate(actions) if action["kind"] != "clean"), len(actions))
    if any(action["kind"] == "clean" for action in actions[first_non_clean:]):
        return None
    if [action for action in actions if action["kind"] == "run"] != [main_action] or any(
            action["kind"] not in {"compile", "run", "clean"} or action.get("expect_failure", False) for action in actions):
        return None
    if case.get("actions") != actions:
        return None
    return {"schema": 1, "family": "jdk_classfile_reader_runtime", "sources": [
        {"source": str(path), "source_sha256": expected[path], "role": "target_java_source"}
        for path in sorted(actual)]}


def classfile_module_options(case):
    policy = classfile_runtime_policy(case)
    if not policy:
        return []
    modules = sorted({item.split("/", 1)[0] for item in policy["module_exports"]})
    options = ["--add-modules", ",".join(modules)]
    for export in policy["module_exports"]:
        options += ["--add-exports", export + "=ALL-UNNAMED"]
    return options


def runtime_stdout_policy(case, staged_source):
    policy = STDOUT_POLICIES["policies"].get(case["id"])
    if not policy: return None
    actual_hash = hashlib.sha256(staged_source.read_bytes()).hexdigest()
    if policy["source_sha256"] != actual_hash or case.get("source_sha256") != actual_hash: return None
    return policy


def normalize_runtime_stdout(output, policy):
    if not policy: return output
    identities, lambdas = {}, {}
    classes = policy.get("identity_classes", [])
    if classes:
        pattern = r"(?<![\w$])(" + "|".join(map(re.escape, classes)) + r")@([0-9a-fA-F]+)(?![\w$])"
        def object_token(match):
            owner, identity = match.group(1), match.group(2).lower()
            known = identities.setdefault(owner, {})
            return owner + "@<object#" + str(known.setdefault(identity, len(known) + 1)) + ">"
        output = re.sub(pattern, object_token, output)
    owners = policy.get("lambda_owners", [])
    if owners:
        pattern = r"(" + "|".join(map(re.escape, owners)) + r")\$\$Lambda(?:\$[0-9]+)?/0x[0-9a-fA-F]+"
        def lambda_token(match):
            owner = match.group(1)
            known = lambdas.setdefault(owner, {})
            return owner + "$$Lambda#" + str(known.setdefault(match.group(0), len(known) + 1))
        output = re.sub(pattern, lambda_token, output)
    if policy.get("unordered_line_pattern"):
        pattern = re.compile(policy["unordered_line_pattern"])
        lines, result, block = output.splitlines(keepends=True), [], []
        for line in lines:
            if pattern.fullmatch(line.rstrip("\r\n")): block.append(line)
            else:
                result.extend(sorted(block)); block.clear(); result.append(line)
        result.extend(sorted(block))
        output = "".join(result)
    return output


def action_modifiers(options, allowed):
    modifiers = options.strip("/").split("/") if options else []
    parsed = {}
    for modifier in modifiers:
        name, separator, value = modifier.partition("=")
        if name not in allowed or name in parsed:
            raise ValueError(f"unsupported or duplicate action modifier: {modifier}")
        if name == "timeout":
            if not separator or not re.fullmatch(r"[1-9][0-9]*", value):
                raise ValueError(f"invalid action timeout: {modifier}")
            parsed[name] = int(value)
        elif name == "ref":
            if not separator or not value: raise ValueError("missing diagnostic reference")
            parsed[name] = value
        elif separator:
            raise ValueError(f"unexpected action modifier value: {modifier}")
        else:
            parsed[name] = True
    return parsed


def runtime_options(words):
    options = []
    while words and words[0].startswith("-"):
        option = words.pop(0)
        assertion = re.fullmatch(r"-(?:ea|da|enableassertions|disableassertions)(?::[\w$.]+)?", option)
        memory = re.fullmatch(r"-X(?:ss|ms|mx)[1-9][0-9]*[kKmMgG]?", option)
        property_ = re.fullmatch(r"-D([\w.]+)(?:=.*)?", option)
        if property_ and property_.group(1) in {"test.src", "test.classes", "test.jdk", "compile.jdk"}:
            raise ValueError(f"reserved test property in JVM option: {option}")
        if not (assertion or memory or property_ or option in {"-esa", "-dsa", "-enablesystemassertions", "-disablesystemassertions", "-Xverify:all", "-verify"}):
            raise ValueError(f"unsupported JVM option: {option}")
        options.append(option)
    return options


def block_comments(source):
    """Skip quoted strings/text blocks so embedded test-source snippets are data."""
    position = 0
    while position < len(source):
        if source.startswith("//", position):
            end = source.find("\n", position)
            position = len(source) if end == -1 else end + 1
        elif source.startswith("/*", position):
            end = source.find("*/", position + 2)
            if end == -1: return
            yield source[position + 2:end]
            position = end + 2
        elif source[position] in ('"', "'"):
            delimiter = '"""' if source.startswith('"""', position) else source[position]
            position += len(delimiter)
            while position < len(source):
                if source[position] == "\\": position += 2
                elif source.startswith(delimiter, position):
                    position += len(delimiter)
                    break
                else: position += 1
        else: position += 1


def tags_in_comments(source):
    for comment in block_comments(source):
        if not re.search(r"(?m)^\s*\*?\s*@test\b", comment): continue
        current = []
        for raw in comment.splitlines():
            if raw.strip() in ("/*", "*/", "*"): continue
            line = re.sub(r"^\s*\*?\s?", "", raw).strip()
            match = re.match(r"@(\w+)(/\S*)?(?:\s+(.*))?$", line)
            if match:
                tag, options, value = match.groups()
                # jtreg creates one description per comment, not per @test tag.
                # Repeated markers in a comment still describe the same test.
                if tag == "test" or current: current.append([tag, options or "", value or ""])
            elif line and current:
                current[-1][2] += " " + line
        if current: yield current


def parse_action(tag, options, text, source, suite, reviewed_release=False):
    words = shlex.split(text)
    if tag == "build":
        if options or not words: raise ValueError("unsupported or empty @build action")
        sources, assemblies = [], []
        for word in words:
            if not CLASS_NAME.fullmatch(word) and word != "module-info":
                raise ValueError(f"unsupported @build class name: {word}")
            candidates = [(source.parent / (word.replace(".", "/") + suffix)).resolve()
                          for suffix in (".java", ".jcod", ".jasm")]
            paths = [path for path in candidates if path.is_relative_to(suite) and path.is_file()]
            if len(paths) != 1: raise ValueError(f"@build requires one unambiguous in-suite source: {word}")
            path = paths[0]
            if path.suffix == ".java":
                if "$" in word or word == "module-info": raise ValueError(f"unsupported Java @build class: {word}")
                sources.append(str(path))
            else: assemblies.append({"source": str(path), "mode": "jcoder" if path.suffix == ".jcod" else "jasm"})
        if sources and assemblies: raise ValueError("mixed Java and assembly @build is not supported")
        action = {"kind": "build", "classes": words, "sources": sources,
                  "expect_failure": False, "javac_flags": [], "diagnostic_reference": None}
        if assemblies: action["assemblies"] = assemblies
        return action
    if tag == "compile":
        if words and all(word.endswith((".jcod", ".jasm")) for word in words):
            if options: raise ValueError("assembly @compile modifiers are not supported")
            assemblies = []
            for word in words:
                path = (source.parent / word).resolve()
                if not path.is_relative_to(suite) or not path.is_file(): raise ValueError(f"invalid assembly source: {word}")
                assemblies.append({"source": str(path), "mode": "jcoder" if path.suffix == ".jcod" else "jasm"})
            return {"kind": "assembly_fixture", "assemblies": assemblies, "sources": []}
        modifiers = action_modifiers(options, {"fail", "ref", "timeout"})
        flags, sources = [], []
        release = None
        compile_words = iter(words)
        for word in compile_words:
            if word in ("-XDrawDiagnostics", "-g", "-proc:none", "-O", "-parameters"):
                # javac Option.O is explicitly a backward-compatibility no-op.
                # Preserve it on the reference command; Rust needs no mode.
                flags.append(word)
            elif word == "-encoding":
                encoding = next(compile_words, None)
                if encoding is None:
                    raise ValueError("missing compiler encoding")
                if encoding.lower() not in ("utf8", "utf-8"):
                    raise ValueError(f"unsupported compiler encoding: {encoding}")
                # The Rust driver reads UTF-8 source. Keep the reference
                # compiler on exactly that encoding, including explicit tags.
                flags.extend(["-encoding", "UTF-8"])
            elif word == "--release" and reviewed_release:
                value = next(compile_words, None)
                if value not in {"8", "11", "17", "21"} or release is not None:
                    raise ValueError("invalid or duplicate reviewed --release")
                release = int(value)
            elif word.startswith("-"):
                raise ValueError(f"unsupported compiler option: {word}")
            elif word.endswith(".java"):
                path = (source.parent / word).resolve()
                if not path.is_relative_to(suite) or not path.is_file():
                    raise ValueError(f"source outside suite or missing: {word}")
                if path.name == "module-info.java":
                    raise ValueError("module descriptor compilation is not supported by the Rust driver")
                sources.append(path)
            else:
                raise ValueError(f"unsupported compile argument: {word}")
        if not sources: sources = [source]
        action = {"kind": "compile", "expect_failure": "fail" in modifiers, "sources": [str(p) for p in sources],
                  "javac_flags": flags, "diagnostic_reference": modifiers.get("ref")}
        if release is not None: action["release"] = release
        if "timeout" in modifiers: action["timeout_seconds"] = modifiers["timeout"]
        return action
    if tag == "clean":
        if options: raise ValueError(f"unsupported clean modifiers: {options}")
        if not words: raise ValueError("clean requires class names")
        for word in words:
            name = word[:-2] if word.endswith(".*") else word
            if word != "*" and not CLASS_NAME.fullmatch(name):
                raise ValueError(f"unsupported clean class pattern: {word}")
        return {"kind": "clean", "classes": words}
    if tag == "run":
        if options: raise ValueError(f"unsupported run tag modifiers: {options}")
        if not words: raise ValueError("missing run action")
        mode = words.pop(0).split("/")
        if mode[0] in {"compile", "clean"}:
            modifiers = "/" + "/".join(mode[1:]) if len(mode) > 1 else ""
            return parse_action(mode[0], modifiers, shlex.join(words), source, suite, reviewed_release)
        if mode[0] not in {"main", "testng"}:
            raise ValueError(f"unsupported run mode: {'/'.join(mode)}")
        modifiers = action_modifiers("/".join(mode[1:]), {"othervm", "fail", "timeout"})
        if any("${" in word for word in words): raise ValueError("jtreg property expansion not supported")
        jvm_options = runtime_options(words)
        if not words or not CLASS_NAME.fullmatch(words[0]): raise ValueError("missing or invalid main class")
        action = {"kind": "run", "main": words[0], "args": words[1:]}
        if mode[0] == "testng":
            if action["args"] or "fail" in modifiers: raise ValueError("unsupported TestNG arguments or /fail")
            action["engine"] = "testng"
        if jvm_options: action["jvm_options"] = jvm_options
        if "fail" in modifiers: action["expect_failure"] = True
        if "timeout" in modifiers: action["timeout_seconds"] = modifiers["timeout"]
        return action
    raise ValueError(f"unsupported action {tag}")


def java_without_comments(source):
    """Mask comments for classification; retain literals and line positions."""
    result, position = [], 0
    while position < len(source):
        if source.startswith("//", position):
            end = position + 2
            while end < len(source) and source[end] not in "\r\n": end += 1
            result.append(" " * (end - position))
            position = end
        elif source.startswith("/*", position):
            close = source.find("*/", position + 2)
            end = len(source) if close < 0 else close + 2
            result.append("".join(char if char in "\r\n" else " " for char in source[position:end]))
            position = end
        elif source[position] in ('"', "'"):
            delimiter = '"""' if source.startswith('"""', position) else source[position]
            start = position
            position += len(delimiter)
            while position < len(source):
                if source[position] == "\\": position = min(position + 2, len(source))
                elif source.startswith(delimiter, position):
                    position += len(delimiter)
                    break
                else: position += 1
            result.append(source[start:position])
        else:
            result.append(source[position])
            position += 1
    return "".join(result)


def compile_only_comment_source_roles(case, sources):
    """Recognize target-only compilation with API words solely in comments.

    This changes source classification, not the compiler result or diagnostics.
    Runtime/build/processor/plugin actions and real API references keep the guard.
    """
    actions = case.get("actions", [])
    if not actions or any(action["kind"] != "compile" or action.get("assemblies") for action in actions): return None
    if any(re.search(r"(?:-processor|-proc:(?!none)|-Xplugin)", flag)
           for action in actions for flag in action.get("javac_flags", [])): return None
    roles, found = [], False
    for path in sorted({Path(source).resolve() for source in sources}):
        if path.suffix != ".java" or not path.is_file(): return None
        text = path.read_text(encoding="utf-8", errors="replace")
        code = java_without_comments(text)
        # Unicode escapes are processed before Java comments. Reject escapes
        # that could alter lexical boundaries, and any escapes in retained code.
        escapes = re.findall(r"\\u+([0-9a-fA-F]{4})", text)
        if any(int(value, 16) in {10, 13, 34, 39, 42, 47, 92} for value in escapes) or re.search(r"\\u+[0-9a-fA-F]{4}", code): return None
        if API_TEST.search(code): return None
        marker = bool(API_TEST.search(text))
        found |= marker
        roles.append({"source": str(path), "source_sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
                      "role": "target_java_source", "api_markers": "comments_only" if marker else "none"})
    return {"schema": 1, "family": "compile_only_comment_references", "sources": roles} if found else None


def discover(suite):
    cases = []
    for source in sorted(suite.rglob("*.java")):
        text = source.read_text(encoding="utf-8", errors="replace")
        for ordinal, tags in enumerate(tags_in_comments(text), 1):
            case = {"id": source.relative_to(suite).as_posix() + f"#{ordinal}", "source": str(source),
                    "source_sha256": hashlib.sha256(source.read_bytes()).hexdigest(), "tags": tags,
                    "summary": next((value for tag, _, value in tags if tag == "summary"), ""), "actions": []}
            reasons = []
            classfile_policy = classfile_runtime_policy(case)
            release_policy = release_compile_policy(case)
            for tag, options, value in tags:
                if tag not in ALLOWED_TAGS and not (classfile_policy and tag in {"modules", "library"}):
                    reasons.append(f"unsupported @{tag}")
                if tag in ("compile", "run", "build", "clean"):
                    try: case["actions"].append(parse_action(tag, options, value, source, suite, bool(release_policy)))
                    except (ValueError, OSError) as error: reasons.append(str(error))
            if not case["actions"] and not reasons:
                package = re.search(r"(?m)^\s*package\s+([\w.]+)\s*;", text)
                main = (package.group(1) + "." if package else "") + source.stem
                case["actions"] = [{"kind": "run", "main": main, "args": []}]
            if case["actions"] and not any(action["kind"] in {"compile", "run"} for action in case["actions"]):
                reasons.append("no compilation or runtime action")
            builds = [index for index, action in enumerate(case["actions"]) if action["kind"] == "build"]
            if builds and (len(builds) != 1 or any(action["kind"] != "clean" for action in case["actions"][:builds[0]])):
                reasons.append("only one initial Java @build action is supported")
            assembly_positions = [index for index, action in enumerate(case["actions"]) if action.get("assemblies")]
            if assembly_positions and (len(assembly_positions) != 1 or any(action["kind"] != "clean" for action in case["actions"][:assembly_positions[0]])):
                reasons.append("only one initial assembly fixture action is supported")
            sources = {str(source)}
            for action in case["actions"]:
                sources.update(action.get("sources", []))
                sources.update(item["source"] for item in action.get("assemblies", []))
                if action["kind"] == "run": sources.add(str(main_source(source, action["main"], suite)))
            release_roles = release_compile_source_roles(case, suite, sources)
            if case["id"] in RELEASE_COMPILE_POLICY["cases"] and not release_roles:
                reasons.append("release compile actions differ from the reviewed target closure")
            roles = release_roles or classfile_source_roles(case, suite, sources) or compile_only_comment_source_roles(case, sources)
            if not roles:
                roles = testng_support.source_roles(case, suite, sources, java_without_comments, API_TEST)
            if any(action.get("engine") == "testng" for action in case["actions"]) and not roles:
                reasons.append("TestNG action is outside the reviewed source-role family")
            if roles: case["source_roles"] = roles
            for path in sources:
                if API_TEST.search(Path(path).read_text(encoding="utf-8", errors="replace")) and not roles:
                    reasons.append("test uses javac/processor APIs or an external harness/process")
                    break
            case["unsupported_reasons"] = sorted(set(reasons))
            case["status"] = "unsupported" if reasons else "not_run"
            cases.append(case)
    return cases


def execute(command, directory, log, timeout, env):
    started = time.perf_counter()
    try:
        result = subprocess.run([str(x) for x in command], cwd=directory, capture_output=True, timeout=timeout, env=env)
        status, code, stdout, stderr = "finished", result.returncode, result.stdout, result.stderr
    except subprocess.TimeoutExpired as error:
        status, code, stdout, stderr = "timeout", None, error.stdout or b"", error.stderr or b""
    log.with_suffix(".stdout").write_bytes(stdout)
    log.with_suffix(".stderr").write_bytes(stderr)
    return {"status": status, "exit_code": code, "elapsed_ms": (time.perf_counter() - started) * 1000,
            "stdout": stdout.decode("utf-8", errors="replace"), "stderr": stderr.decode("utf-8", errors="replace"),
            "command": [str(x) for x in command]}


def diagnostic_golden_lines(text):
    """Match jtreg 7.2+1 CompileAction's BufferedReader.readLine comparison."""
    if not text: return []
    lines = re.split(r"\r\n|\r|\n", text)
    if text.endswith(("\r", "\n")): lines.pop()
    return lines


def check_draw_diagnostics(path, actual, reference, golden):
    """Only a compiler-certified complete report can validate a golden file."""
    if not path.is_file(): return "incomplete", {"complete": False, "reason": "no Rust diagnostic report"}
    try:
        report = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return "failed", {"complete": False, "reason": "invalid Rust diagnostic report"}
    if not isinstance(report, dict) or report.get("schema") != 1 or type(report.get("complete")) is not bool or not isinstance(report.get("output"), str):
        return "failed", {"complete": False, "reason": "invalid Rust diagnostic report schema"}
    if not report["complete"]: return "incomplete", report
    normalize = lambda text: text.replace("\r\n", "\n")
    # The certificate must describe all bytes actually emitted by Rust.
    if actual["stdout"] or normalize(actual["stderr"]) != normalize(report["output"]): return "failed", report
    if golden is None: return "incomplete", report
    if not golden.is_file(): return "reference_incompatible", report
    expected = golden.read_text(encoding="utf-8")
    if reference["stdout"] or diagnostic_golden_lines(reference["stderr"]) != diagnostic_golden_lines(expected): return "reference_incompatible", report
    if diagnostic_golden_lines(report["output"]) != diagnostic_golden_lines(expected): return "failed", report
    return "matched", report


def clean_output(classes, patterns, verification_archive=None):
    """Mirror jtreg clean in one isolated class output; packages are nonrecursive."""
    root = classes.resolve()
    deleted = []
    for pattern in patterns:
        if pattern == "*" or pattern.endswith(".*"):
            package = "" if pattern == "*" else pattern[:-2].replace(".", "/")
            directory = (root / package).resolve()
            if not directory.is_relative_to(root): raise ValueError("clean directory outside test classes")
            victims = list(directory.iterdir()) if directory.is_dir() else []
        else:
            victims = [root / (pattern.replace(".", "/") + ".class")]
        for victim in victims:
            if not victim.resolve().is_relative_to(root): raise ValueError("clean target outside test classes")
            if victim.is_file():
                if verification_archive is not None and victim.suffix == ".class":
                    archived = verification_archive / victim.relative_to(root)
                    archived.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copy2(victim, archived)
                victim.unlink()
                deleted.append(victim.relative_to(root).as_posix())
    return deleted


def generated_classes(root, fixture_inputs=None):
    return [path for path in sorted(root.rglob("*.class")) if not fixture_inputs
            or fixture_inputs.get(path.relative_to(root).as_posix()) != hashlib.sha256(path.read_bytes()).hexdigest()]


def class_inventory(outputs, fixture_inputs=None):
    names = {name: {path.relative_to(classes).as_posix() for path in generated_classes(classes, (fixture_inputs or {}).get(name))}
             for name, classes in outputs.items()}
    return {"missing": sorted(names["javac"] - names["rust"]), "extra": sorted(names["rust"] - names["javac"])}


def main_source(source, main, suite):
    """The main class may be in a sibling file instead of the @test file."""
    relative = main.split("$", 1)[0].replace(".", "/") + ".java"
    candidate = (source.parent / relative).resolve()
    return candidate if candidate.is_relative_to(suite.resolve()) and candidate.is_file() else source


def selected_sources(manifest, requested, copied, common, suite):
    """Copy the reference parser's dependency closure; never compile all siblings."""
    copied, common, suite = copied.resolve(), common.resolve(), suite.resolve()
    explicit = {path.resolve() for path in requested}
    sources, provenance, seen = [], [], set()
    for line in manifest.read_text(encoding="utf-8").splitlines():
        if not line.strip(): continue
        path = Path(line).resolve()
        if path.is_relative_to(copied):
            original = common / path.relative_to(copied)
        elif path.is_relative_to(common) and path.is_relative_to(suite):
            original = path
            path = copied / original.relative_to(common)
            path.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(original, path)
        else:
            raise ValueError(f"implicit source outside the test source roots: {path}")
        if path in seen: continue
        if path.suffix != ".java" or not path.is_file(): raise ValueError(f"invalid selected source: {path}")
        seen.add(path)
        sources.append(path)
        provenance.append({"source": str(original), "source_sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
                           "role": "explicit" if path in explicit else "implicit"})
    if not explicit.issubset(seen): raise ValueError("reference source selection omitted an explicit input")
    return sources, provenance


def run_case(case, suite, destination, driver, jdk, helpers, timeout, env, asmtools=None, testng=None):
    suite, destination = suite.resolve(), destination.resolve()
    identity = hashlib.sha256(case["id"].encode()).hexdigest()[:16]
    work = destination / "cases" / identity
    work.mkdir(parents=True)
    case["artifacts"] = str(work)
    source = Path(case["source"]).resolve()
    paths = {source}
    framework = None
    framework_jars = []
    if any(action.get("engine") == "testng" for action in case["actions"]):
        roles = testng_support.source_roles(case, suite, paths, java_without_comments, API_TEST)
        if not roles or testng is None:
            case.setdefault("unsupported_reasons", []).append("reviewed TestNG source roles and locked framework are required")
            return "unsupported"
        framework = framework_metadata(testng)
        framework_jars = framework["jars"]
        case["source_roles"] = roles
        case["testng_framework"] = framework
        paths.update(Path(item["source"]) for item in roles["sources"])
    for action in case["actions"]:
        paths.update(Path(p).resolve() for p in action.get("sources", []))
        paths.update(Path(item["source"]).resolve() for item in action.get("assemblies", []))
        if action["kind"] == "run": paths.add(main_source(source, action["main"], suite))
    release_roles = release_compile_source_roles(case, suite, paths)
    if (case["id"] in RELEASE_COMPILE_POLICY["cases"] or any("release" in action for action in case["actions"])) and not release_roles:
        case.setdefault("unsupported_reasons", []).append("per-action release requires reviewed original actions and sources")
        return "unsupported"
    if release_roles:
        case["source_roles"] = release_roles
        symbols = jdk / "lib/ct.sym"
        if not symbols.is_file():
            case.setdefault("unsupported_reasons", []).append("reviewed release compilation requires JDK ct.sym")
            return "unsupported"
        case["release_platform"] = {"jdk": str(jdk), "ct_sym": str(symbols),
            "ct_sym_sha256": hashlib.sha256(symbols.read_bytes()).hexdigest(),
            "policy_sha256": hashlib.sha256(RELEASE_COMPILE_POLICY_BYTES).hexdigest()}
    module_options = classfile_module_options(case)
    if module_options:
        roles = classfile_source_roles(case, suite, paths)
        if not roles:
            case.setdefault("unsupported_reasons", []).append("classfile reader target closure differs from reviewed sources")
            return "unsupported"
        case["source_roles"] = roles
        modules = sorted({item.split("/", 1)[0] for item in classfile_runtime_policy(case)["module_exports"]})
        case["jdk_module_access"] = {"options": module_options, "inputs": [
            {"path": str(jdk / "jmods" / (module + ".jmod")),
             "sha256": hashlib.sha256((jdk / "jmods" / (module + ".jmod")).read_bytes()).hexdigest()}
            for module in modules]}
    common = Path(os.path.commonpath([str(path.parent) for path in paths]))
    copied = work / "sources"
    for parent in {p.parent for p in paths}:
        target = copied / parent.relative_to(common)
        target.mkdir(parents=True, exist_ok=True)
        # Do not modify the pinned upstream tree, even when a test writes test.src.
        for sibling in parent.iterdir():
            if sibling.is_file(): shutil.copy2(sibling, target / sibling.name)
    def local(path): return copied / path.relative_to(common)
    src = local(source)
    outputs = {}
    verification_archives = {}
    for name in ("javac", "rust"):
        outputs[name] = work / name
        outputs[name].mkdir()
        verification_archives[name] = work / (name + "-verification-dependencies")
    case["action_results"] = []
    incomplete = False
    fixture_inputs = {name: {} for name in outputs}
    actions = [dict(action) for action in case["actions"]]
    for index, action in enumerate(actions):
        if action.get("assemblies"):
            if asmtools is None:
                case.setdefault("unsupported_reasons", []).append("locked asmtools jar is required")
                return "unsupported"
            tool = jar_metadata(asmtools)
            stage = {"kind": "assembly_fixture", "action": action["kind"], "role": "assembly_fixture", "usage": "compiler_input",
                     "tool": tool, "source_inputs": [], "results": {}, "installed_inputs": {}}
            case["action_results"].append(stage)
            emitted = {}
            for ordinal, item in enumerate(action["assemblies"]):
                original = Path(item["source"]).resolve()
                input_path = local(original)
                directory = work / f"assembly-{index}-{ordinal}"
                directory.mkdir()
                stage["source_inputs"].append({"source": str(original), "source_sha256": hashlib.sha256(input_path.read_bytes()).hexdigest(), "mode": item["mode"]})
                command = [jdk / "bin/java.exe", "-Dfile.encoding=UTF-8", "-Duser.language=en", "-Duser.country=US",
                           "-cp", os.pathsep.join([str(helpers), str(asmtools)]), "AssembleFixture", item["mode"], directory, input_path]
                result = execute(command, work, work / f"{index}-assembly-{ordinal}", timeout, env)
                stage["results"][f"asmtools-{ordinal}"] = result
                if result["status"] == "timeout": return "reference_timeout"
                if result["exit_code"] != 0: return "reference_incompatible"
                files = list(directory.rglob("*.class"))
                if not files: raise ValueError("assembler produced no class fixture")
                for path in files:
                    relative = path.relative_to(directory).as_posix()
                    if relative in emitted: raise ValueError(f"duplicate fixture class: {relative}")
                    emitted[relative] = path
            if action["kind"] == "build":
                missing = [target for target in action["classes"] if target.replace(".", "/") + ".class" not in emitted]
                if missing:
                    stage["missing_build_targets"] = missing
                    return "reference_incompatible"
            for name, classes in outputs.items():
                artifacts = []
                for relative, path in sorted(emitted.items()):
                    target = classes / relative
                    target.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copyfile(path, target)
                    digest = hashlib.sha256(target.read_bytes()).hexdigest()
                    fixture_inputs[name][relative] = digest
                    artifacts.append({"classfile": relative, "sha256": digest, "size_bytes": target.stat().st_size})
                stage["installed_inputs"][name] = artifacts
            if stage["installed_inputs"]["javac"] != stage["installed_inputs"]["rust"]:
                raise ValueError("assembler fixture inputs differ between compilers")
            continue
        if action["kind"] == "clean":
            case["action_results"].append({"kind": "clean", "patterns": action["classes"],
                "results": {name: {"deleted": clean_output(classes, action["classes"], verification_archives[name])} for name, classes in outputs.items()}})
            continue
        if action["kind"] == "run":
            classfile = outputs["javac"] / (action["main"].replace(".", "/") + ".class")
            if not classfile.is_file() and not action.get("implicit_compile_attempted"):
                action["implicit_compile_attempted"] = True
                implicit = {"kind": "compile", "sources": [str(main_source(source, action["main"], suite))], "expect_failure": False,
                            "javac_flags": [], "diagnostic_reference": None}
                if action.get("engine") == "testng":
                    implicit["sources"] = [item["source"] for item in case["source_roles"]["sources"]]
                actions.insert(index, implicit)
                action = implicit
        action_timeout = min(timeout, action.get("timeout_seconds", timeout))
        if action["kind"] in {"compile", "build"}:
            sources = [local(Path(p).resolve()) for p in action["sources"]]
            manifest = work / f"sources-{index}.txt"
            manifest.write_text("\n".join(str(p) for p in sources) + "\n", encoding="utf-8")
            requested_manifest = work / f"requested-sources-{index}.txt"
            requested_manifest.write_text(manifest.read_text(encoding="utf-8"), encoding="utf-8")
            selected = work / f"selected-sources-{index}.txt"
            selected.write_text(manifest.read_text(encoding="utf-8"), encoding="utf-8")
            packages = work / f"source-packages-{index}.txt"
            packages.write_text("", encoding="utf-8")
            options = work / f"javac-options-{index}.txt"
            release = str(action.get("release", 21))
            platform_options = ["-source", "21", "-target", "21"] + module_options if module_options else ["--release", release]
            reference_options = ["-encoding", "UTF-8", "-proc:none"] + platform_options + ["-implicit:class",
                                 "-sourcepath", os.pathsep.join([str(src.parent), str(source.parent)]),
                                 "-classpath", os.pathsep.join([str(outputs["javac"])] + framework_jars), "-d", str(outputs["javac"])] + action["javac_flags"]
            options.write_text("\n".join(reference_options) + "\n", encoding="utf-8")
            cp_file = work / "classpath.txt"
            cp_file.write_text(os.pathsep.join([str(outputs["rust"])] + framework_jars), encoding="utf-8")
            diagnostic_report = work / f"rust-diagnostics-{index}.json"
            diagnostic_report.unlink(missing_ok=True)
            commands = {
                "javac": [jdk / "bin/java.exe", "-Dfile.encoding=UTF-8", "-Duser.language=en", "-Duser.country=US",
                          "-cp", helpers, "CompileWithSources", requested_manifest, options, selected, packages],
                "rust": [driver, "--sources", manifest, "--classpath-file", cp_file, "--source-packages-file", packages,
                         "--release", release, "--output-dir", outputs["rust"],
                         "--diagnostics-file", diagnostic_report]
                        + (["--host-platform"] if module_options else [])
                        + (["--draw-diagnostics"] if "-XDrawDiagnostics" in action["javac_flags"] else [])
                        + (["--debug-locals"] if "-g" in action["javac_flags"] else [])
                        + (["--parameters"] if "-parameters" in action["javac_flags"] else []),
            }
            stage = {"kind": action["kind"], "expected_failure": action["expect_failure"], "results": {}}
            if release_roles: stage["release"] = int(release)
            if action["kind"] == "build": stage["build_targets"] = action["classes"]
            stage["results"]["javac"] = execute(commands["javac"], work, work / f"{index}-javac-compile", action_timeout, env)
            case["action_results"].append(stage)
            ref = stage["results"]["javac"]
            if ref["status"] == "timeout": return "reference_timeout"
            if ref["exit_code"] not in (0, 1): return "reference_incompatible"
            sources, stage["input_sources"] = selected_sources(selected, sources, copied, common, suite)
            if release_roles:
                originals = {Path(item["source"]).resolve() for item in stage["input_sources"]}
                expected = {Path(item["source"]).resolve(): item["source_sha256"] for item in release_roles["sources"]}
                if not release_compile_source_roles(case, suite, originals) or any(
                        hashlib.sha256(path.read_bytes()).hexdigest() != expected[Path(item["source"]).resolve()]
                        for path, item in zip(sources, stage["input_sources"])):
                    case.setdefault("unsupported_reasons", []).append("release compile selected sources differ from reviewed target closure")
                    return "unsupported"
            if module_options:
                originals = {Path(item["source"]).resolve() for item in stage["input_sources"]}
                if not classfile_source_roles(case, suite, originals):
                    case.setdefault("unsupported_reasons", []).append("classfile reader selected sources differ from reviewed target closure")
                    return "unsupported"
            if framework:
                selected_originals = {Path(item["source"]).resolve() for item in stage["input_sources"]}
                roles = testng_support.source_roles(case, suite, selected_originals, java_without_comments, API_TEST)
                if not roles or selected_originals != {Path(item["source"]) for item in roles["sources"]}:
                    case.setdefault("unsupported_reasons", []).append("TestNG selected sources differ from reviewed target closure")
                    return "unsupported"
            stage["source_packages"] = sorted(set(packages.read_text(encoding="utf-8").splitlines()))
            if any(not CLASS_NAME.fullmatch(package) for package in stage["source_packages"]):
                raise ValueError("invalid source-path package metadata")
            manifest.write_text("\n".join(str(path) for path in sources) + "\n", encoding="utf-8")
            for path, provenance in zip(sources, stage["input_sources"]):
                if path.name == "module-info.java":
                    case.setdefault("unsupported_reasons", []).append("implicit module descriptor compilation is not supported by the Rust driver")
                    return "unsupported"
                if provenance["role"] == "implicit" and API_TEST.search(path.read_text(encoding="utf-8", errors="replace")):
                    original_sources = paths | {Path(item["source"]).resolve() for item in stage["input_sources"]}
                    roles = compile_only_comment_source_roles(case, original_sources) or (
                        testng_support.source_roles(case, suite, original_sources, java_without_comments, API_TEST) if framework else None)
                    if roles:
                        case["source_roles"] = roles
                    else:
                        reason = "implicit source uses javac/processor APIs or an external harness/process"
                        case.setdefault("unsupported_reasons", []).append(reason)
                        return "unsupported"
            stage["results"]["rust"] = execute(commands["rust"], work, work / f"{index}-rust-compile", action_timeout, env)
            actual = stage["results"]["rust"]
            if (ref["exit_code"] != 0) != action["expect_failure"]: return "reference_incompatible"
            if actual["status"] == "timeout": return "timeout"
            if "panicked at" in actual["stderr"] or actual["exit_code"] not in (0, 1): return "crashed"
            if (actual["exit_code"] != 0) != action["expect_failure"]: return "failed"
            if action["expect_failure"]:
                golden = source.parent / action["diagnostic_reference"] if action["diagnostic_reference"] else None
                checked, stage["diagnostic_check"] = check_draw_diagnostics(diagnostic_report, actual, ref, golden)
                if checked in {"failed", "reference_incompatible"}: return checked
                if checked != "matched": incomplete = True
            elif action["diagnostic_reference"]:
                golden = source.parent / action["diagnostic_reference"]
                if not golden.is_file() or golden.read_bytes().strip(): incomplete = True
            if not action["expect_failure"]:
                stage["class_inventory"] = class_inventory(outputs, fixture_inputs)
                if any(stage["class_inventory"].values()):
                    case["class_inventory"] = stage["class_inventory"]
                    return "failed"
                if release_roles:
                    verification = {"kind": "release-compile-verification", "source_action": index,
                                    "release": int(release), "results": {}}
                    case["action_results"].append(verification)
                    for name, classes in outputs.items():
                        required = release_compile_policy(case)["required_positive_classes"]
                        missing = [value for value in required if not (classes / value).is_file()]
                        if missing:
                            verification["missing_classes"] = {name: missing}
                            return "reference_incompatible" if name == "javac" else "failed"
                        files = generated_classes(classes, fixture_inputs[name])
                        manifest = work / f"{name}-release-{index}-classes.txt"
                        manifest.write_text("\n".join(path.relative_to(classes).with_suffix("").as_posix().replace("/", ".")
                                                     for path in files), encoding="utf-8")
                        command = [jdk / "bin/java.exe", "-Dfile.encoding=UTF-8", "-Xverify:all", "-cp",
                                   os.pathsep.join([str(helpers), str(classes)]), "VerifyClasses", manifest]
                        verified = execute(command, work, work / f"{index}-{name}-release-verify", action_timeout, env)
                        verified["classfiles"] = [{"classfile": path.relative_to(classes).as_posix(),
                            "sha256": hashlib.sha256(path.read_bytes()).hexdigest()} for path in files]
                        verification["results"][name] = verified
                        if verified["status"] == "timeout": return "reference_timeout" if name == "javac" else "timeout"
                        if verified["exit_code"] != 0: return "reference_incompatible" if name == "javac" else "failed"
            if action["kind"] == "build":
                stage["build_artifacts"] = {name: [
                    {"classfile": path.relative_to(classes).as_posix(), "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
                     "size_bytes": path.stat().st_size} for path in sorted(classes.rglob("*.class"))]
                    for name, classes in outputs.items()}
                for name, classes in outputs.items():
                    missing = [target for target in action["classes"]
                               if not (classes / (target.replace(".", "/") + ".class")).is_file()]
                    if missing:
                        stage["missing_build_targets"] = {name: missing}
                        return "reference_incompatible" if name == "javac" else "failed"
                # Validate each compiler's own Java dependencies before @clean
                # can deliberately remove one and make the classpath incomplete.
                verification = {"kind": "build-verification", "results": {}}
                for name, classes in outputs.items():
                    files = sorted(classes.rglob("*.class"))
                    manifest = work / f"{name}-build-{index}-classes.txt"
                    manifest.write_text("\n".join(path.relative_to(classes).with_suffix("").as_posix().replace("/", ".") for path in files), encoding="utf-8")
                    command = [jdk / "bin/java.exe", "-Dfile.encoding=UTF-8", "-Xverify:all", "-cp",
                               os.pathsep.join([str(helpers), str(classes)]), "VerifyClasses", manifest]
                    verification["results"][name] = execute(command, work, work / f"{index}-build-{name}-verify", action_timeout, env)
                case["action_results"].append(verification)
                if verification["results"]["javac"]["status"] == "timeout": return "reference_timeout"
                if verification["results"]["javac"]["exit_code"] != 0: return "reference_incompatible"
                if verification["results"]["rust"]["status"] == "timeout": return "timeout"
                if verification["results"]["rust"]["exit_code"] != 0: return "failed"
            continue
        stage = {"kind": "runtime", "expected_failure": action.get("expect_failure", False), "results": {}}
        stdout_policy = None if action.get("expect_failure") else runtime_stdout_policy(case, src)
        if stdout_policy:
            stage["stdout_policy"] = copy.deepcopy(stdout_policy)
            stage["stdout_policy_sha256"] = STDOUT_POLICY_SHA256
        for name, classes in outputs.items():
            directory = work / (name + "-run-" + str(index))
            directory.mkdir()
            runtime_sources = directory / "sources"
            shutil.copytree(copied, runtime_sources)
            runtime_src = runtime_sources / src.relative_to(copied)
            command = [jdk / "bin/java.exe"] + module_options + action.get("jvm_options", []) + ["-Dfile.encoding=UTF-8", "-Xverify:all", "-Dtest.src=" + str(runtime_src.parent),
                       "-Dtest.classes=" + str(classes), "-Dtest.jdk=" + str(jdk), "-Dcompile.jdk=" + str(jdk),
                       "-cp", classes, action["main"]] + action["args"]
            if action.get("engine") == "testng":
                evidence = directory / "testng-results.json"
                command = command[:-3] + ["-cp", os.pathsep.join([str(helpers), str(classes)] + framework_jars),
                                             "RunTestNG", action["main"], evidence]
            stage["results"][name] = execute(command, directory, work / f"{index}-{name}-run", action_timeout, env)
            if action.get("engine") == "testng" and evidence.is_file():
                stage["results"][name]["testng"] = testng_support.execution_evidence(evidence, classes, framework)
            normalized = stage["results"][name]["stdout"]
            for path, token in [(runtime_sources, "<test.sources>"), (classes, "<test.classes>"), (directory, "<test.work>")]:
                normalized = normalized.replace(str(path), token).replace(path.as_posix(), token)
            stage["results"][name]["normalized_stdout"] = normalize_runtime_stdout(normalized, stdout_policy)
        case["action_results"].append(stage)
        ref, actual = stage["results"]["javac"], stage["results"]["rust"]
        if ref["status"] == "timeout": return "reference_timeout"
        expected_failure = action.get("expect_failure", False)
        if (ref["exit_code"] != 0) != expected_failure: return "reference_incompatible"
        if actual["status"] == "timeout": return "timeout"
        if (actual["exit_code"] != 0) != expected_failure or ref["normalized_stdout"] != actual["normalized_stdout"]: return "failed"
        if action.get("engine") == "testng":
            if not ref.get("testng", {}).get("complete_success"): return "reference_incompatible"
            if not actual.get("testng", {}).get("complete_success"): return "failed"
            if ref["testng"]["execution_identities"] != actual["testng"]["execution_identities"]: return "failed"
        if expected_failure:
            # A launcher/verification failure must not substitute for the intended
            # test exception. Full runtime diagnostic matching remains incomplete.
            for result_ in (ref, actual):
                exception = re.search(r'^Exception in thread "main" ([\w.$]+)', result_["stderr"], re.MULTILINE)
                result_["exception_type"] = exception.group(1) if exception else None
            if not ref["exception_type"]: return "reference_incompatible"
            if actual["exception_type"] != ref["exception_type"]: return "failed"
            incomplete = True
    # Also verify compile-only positive tests; generated code must be loadable.
    if not any(action["kind"] == "compile" and action.get("expect_failure") for action in actions):
        stage = {"kind": "verification", "results": {}}
        for name, classes in outputs.items():
            files = generated_classes(classes, fixture_inputs[name])
            manifest = work / (name + "-classes.txt")
            manifest.write_text("\n".join(p.relative_to(classes).with_suffix("").as_posix().replace("/", ".") for p in files), encoding="utf-8")
            archive = verification_archives[name]
            dependencies = sorted(archive.rglob("*.class")) if archive.exists() else []
            classpath = os.pathsep.join(str(path) for path in [helpers, classes] + ([archive] if dependencies else []) + framework_jars)
            command = [jdk / "bin/java.exe"] + module_options + ["-Dfile.encoding=UTF-8", "-Xverify:all", "-cp", classpath, "VerifyClasses", manifest]
            stage["results"][name] = execute(command, work, work / (name + "-verify"), timeout, env)
            if dependencies:
                stage["results"][name]["verification_dependencies"] = [
                    {"classfile": path.relative_to(archive).as_posix(),
                     "sha256": hashlib.sha256(path.read_bytes()).hexdigest()} for path in dependencies]
        case["action_results"].append(stage)
        if stage["results"]["javac"]["exit_code"] != 0: return "reference_incompatible"
        if stage["results"]["rust"]["status"] == "timeout": return "timeout"
        if stage["results"]["rust"]["exit_code"] != 0: return "failed"
        case["class_inventory"] = class_inventory(outputs, fixture_inputs)
        if any(case["class_inventory"].values()): return "failed"
    if module_options and any(hashlib.sha256(Path(item["path"]).read_bytes()).hexdigest() != item["sha256"]
                              for item in case["jdk_module_access"]["inputs"]):
        raise ValueError("classfile reader JDK module changed during execution")
    if release_roles and hashlib.sha256(Path(case["release_platform"]["ct_sym"]).read_bytes()).hexdigest() != case["release_platform"]["ct_sym_sha256"]:
        raise ValueError("release platform symbols changed during execution")
    if release_roles and not release_compile_source_roles(case, suite, paths):
        raise ValueError("reviewed release sources or diagnostic references changed during execution")
    return "outcome_only" if incomplete else "passed"


def failed_case_ids(previous):
    if previous.get("upstream", {}).get("commit") != LOCK["commit"]:
        raise ValueError("previous report upstream revision does not match lock")
    if not isinstance(previous.get("cases"), list):
        raise ValueError("--failed-from requires the raw report.json containing cases")
    return {case["id"] for case in previous["cases"]
            if case["status"] in ("failed", "crashed", "timeout", "adapter_error")}


def save_report(path, report):
    """Keep the last complete JSON document if a process stops during a save."""
    contents = json.dumps(report, ensure_ascii=True, indent=2) + "\n"
    temporary = path.with_name(path.name + ".tmp")
    with temporary.open("w", encoding="utf-8", newline="\n") as output:
        output.write(contents)
        output.flush()
        os.fsync(output.fileno())
    os.replace(temporary, path)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--suite", type=Path, default=ROOT / LOCK["destination"] / LOCK["suite"])
    parser.add_argument("--jdk", type=Path)
    parser.add_argument("--driver", type=Path, default=ROOT / "target/release/javac-comparison-driver.exe")
    parser.add_argument("--asmtools", type=Path, default=asmtools_destination() / "asmtools.jar")
    parser.add_argument("--testng", type=Path, default=testng_destination(), help="directory containing all locked TestNG inputs; fetch_testng.py prepares it")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--inventory-only", action="store_true")
    parser.add_argument("--max-tests", type=int, default=100, help="0 runs all supported tests")
    parser.add_argument("--include", action="append", default=[], help="test ID glob (repeatable)")
    selection = parser.add_mutually_exclusive_group()
    selection.add_argument("--case-list", type=Path, help="UTF-8 file containing exact test IDs, one per line")
    selection.add_argument("--failed-from", type=Path, help="rerun only failures/crashes/timeouts/adapter errors from a prior raw report.json")
    parser.add_argument("--timeout", type=float, default=15)
    parser.add_argument("--jobs", type=int, default=1, help="isolated test workers; not a performance benchmark")
    args = parser.parse_args()
    if args.max_tests < 0 or args.timeout <= 0 or not 1 <= args.jobs <= 16: parser.error("invalid test count, timeout or jobs")
    suite = args.suite.resolve()
    if not suite.is_dir(): parser.error("suite not found; run tools/fetch_openjdk_tests.py")
    checkout = suite.parents[3]
    command = ["git", "-c", "safe.directory=" + checkout.as_posix(), "-C", str(checkout)]
    revision = subprocess.check_output(command + ["rev-parse", "HEAD"], text=True).strip()
    if revision != LOCK["commit"]: parser.error("upstream revision does not match lock")
    if subprocess.check_output(command + ["status", "--porcelain"], text=True).strip(): parser.error("upstream checkout is modified")
    cases = discover(suite)
    previous = None
    if args.case_list or args.failed_from:
        if args.failed_from:
            try:
                previous = json.loads(args.failed_from.read_text(encoding="utf-8"))
                requested = failed_case_ids(previous)
            except (OSError, ValueError, KeyError, TypeError) as error:
                parser.error(str(error))
        else:
            requested = {line.strip() for line in args.case_list.read_text(encoding="utf-8").splitlines() if line.strip() and not line.lstrip().startswith('#')}
        missing = requested - {case["id"] for case in cases}
        if missing: parser.error("test IDs missing from pinned suite: " + repr(sorted(missing)))
        cases = [case for case in cases if case["id"] in requested]
    if args.include:
        import fnmatch
        cases = [case for case in cases if any(fnmatch.fnmatchcase(case["id"], pattern) for pattern in args.include)]
        if not cases: parser.error("include patterns matched no tests")
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    destination = (args.output or ROOT / "target/openjdk-tests" / stamp).resolve()
    if destination.exists(): parser.error("output must be a new directory")
    destination.mkdir(parents=True)
    assembly_cases = [case for case in cases if case["status"] == "not_run" and any(action.get("assemblies") for action in case["actions"])]
    asmtools = None
    if assembly_cases:
        try:
            jar_metadata(args.asmtools)
            asmtools = destination / "asmtools.jar"
            shutil.copyfile(args.asmtools, asmtools)
            jar_metadata(asmtools)
        except (OSError, ValueError) as error:
            asmtools = None
            for case in assembly_cases:
                case["status"] = "unsupported"
                case["unsupported_reasons"].append(f"locked asmtools unavailable: {error}")
    testng_cases = [case for case in cases if case["status"] == "not_run" and any(action.get("engine") == "testng" for action in case["actions"])]
    testng = None
    if testng_cases:
        try:
            metadata = framework_metadata(args.testng)
            testng = destination / "testng"
            testng.mkdir()
            for artifact in metadata["artifacts"]:
                shutil.copyfile(artifact["path"], testng / artifact["file"])
            framework_metadata(testng)
        except (OSError, ValueError) as error:
            testng = None
            for case in testng_cases:
                case["status"] = "unsupported"
                case["unsupported_reasons"].append(f"locked TestNG framework unavailable: {error}")
    report = {"upstream": LOCK, "suite": str(suite), "utc": stamp, "adapter": "standalone jtreg directive subset",
              "adapter_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
              "source_selection": "Reference javac PARSE events select the same explicit and implicit Java inputs for Rust; no reference bytecode is used by Rust",
              "source_selection_schema": 2,
              "test_description_schema": 2,
              "clean_verification": "Compile and runtime outputs honor @clean; final JVM verification alone can load each compiler's own archived deleted dependencies, after current outputs on the classpath",
              "stdout_policy_sha256": STDOUT_POLICY_SHA256,
              "runtime_stdout_comparison": "Exact after path normalization, with source-hash-bound audited policies for VM identities and reflection log order; original stdout retained",
              "source_package_selection": "Nonempty SOURCE_PATH source listings provide package existence only; unparsed types are not registered or emitted",
              "source_selector_sha256": hashlib.sha256((ROOT / "fixtures/verification/CompileWithSources.java").read_bytes()).hexdigest(),
              "asmtools": jar_metadata(asmtools) if asmtools else None,
              "testng": framework_metadata(testng) if testng else None,
              "testng_runner_sha256": hashlib.sha256((ROOT / "fixtures/verification/RunTestNG.java").read_bytes()).hexdigest(),
              "testng_support_sha256": hashlib.sha256(Path(testng_support.__file__).read_bytes()).hexdigest(),
              "testng_fetcher_sha256": hashlib.sha256((ROOT / "tools/fetch_testng.py").read_bytes()).hexdigest(),
              "testng_source_roles_sha256": hashlib.sha256(testng_support.POLICY_BYTES).hexdigest(),
              "classfile_runtime_source_roles_sha256": hashlib.sha256(CLASSFILE_POLICY_BYTES).hexdigest(),
              "release_compile_source_roles_sha256": hashlib.sha256(RELEASE_COMPILE_POLICY_BYTES).hexdigest(),
              "fixture_assembler_sha256": hashlib.sha256((ROOT / "fixtures/verification/AssembleFixture.java").read_bytes()).hexdigest(),
              "full_suite_passed": False, "diagnostic_golden_checks": "complete Rust draw reports match raw stderr, then match reference and golden lines using jtreg BufferedReader rules; incomplete reports remain outcome_only",
              "diagnostic_output_policy_sha256": hashlib.sha256((ROOT / "fixtures/openjdk/diagnostic-output-policy.json").read_bytes()).hexdigest(),
              "runtime_failure_checks": "expected uncaught main exception type and stdout; complete failure diagnostics remain outcome_only",
              "options": {"max_tests": args.max_tests, "includes": args.include, "case_list": str(args.case_list) if args.case_list else None,
                          "failed_from": str(args.failed_from.resolve()) if args.failed_from else None,
                          "timeout": args.timeout, "jobs": args.jobs}, "cases": cases}
    if previous is not None:
        report["selection_baseline"] = {"driver_sha256": previous.get("driver_sha256"),
                                        "report_sha256": hashlib.sha256(args.failed_from.read_bytes()).hexdigest(),
                                        "counts": previous.get("counts")}
    last_saved = 0.0
    def save(force=False):
        nonlocal last_saved
        if not force and time.monotonic() - last_saved < 10: return
        report["counts"] = dict(collections.Counter(case["status"] for case in cases))
        report["unsupported_reasons"] = dict(collections.Counter(reason for case in cases for reason in case["unsupported_reasons"]))
        save_report(destination / "report.json", report)
        last_saved = time.monotonic()
    save(force=True)
    print("Inventory:", json.dumps(report["counts"]), flush=True)
    if args.inventory_only:
        print("Report:", str(destination / "report.json").encode("ascii", errors="backslashreplace").decode())
        return 0
    if not args.jdk or not args.driver.is_file(): parser.error("--jdk and a built driver are required")
    env = os.environ.copy()
    env["JAVA_HOME"] = str(args.jdk.resolve())
    env.pop("RUSTY_JAVAC_TRACE", None)
    driver = destination / "driver.exe"
    shutil.copy2(args.driver, driver)
    report["driver_sha256"] = hashlib.sha256(driver.read_bytes()).hexdigest()
    report["jdk_release"] = (args.jdk / "release").read_text(encoding="utf-8")
    helpers = destination / "helpers"
    helpers.mkdir()
    compiled = execute([args.jdk / "bin/javac.exe", "-encoding", "UTF-8", "--release", "8", "-d", helpers,
                        ROOT / "fixtures/verification/VerifyClasses.java"], helpers, helpers / "build", 60, env)
    if compiled["exit_code"] != 0: raise RuntimeError(compiled["stderr"])
    if testng:
        framework = framework_metadata(testng)
        compiled = execute([args.jdk / "bin/javac.exe", "-encoding", "UTF-8", "--release", "21", "-proc:none",
                            "-cp", os.pathsep.join(framework["jars"]), "-d", helpers,
                            ROOT / "fixtures/verification/RunTestNG.java"],
                           helpers, helpers / "testng-runner-build", 60, env)
        if compiled["exit_code"] != 0: raise RuntimeError(compiled["stderr"])
    compiled = execute([args.jdk / "bin/javac.exe", "-encoding", "UTF-8", "--release", "21", "-d", helpers,
                        ROOT / "fixtures/verification/CompileWithSources.java"], helpers, helpers / "source-selector-build", 60, env)
    if compiled["exit_code"] != 0: raise RuntimeError(compiled["stderr"])
    if asmtools:
        compiled = execute([args.jdk / "bin/javac.exe", "-encoding", "UTF-8", "--release", "17", "-cp", asmtools,
                            "-d", helpers, ROOT / "fixtures/verification/AssembleFixture.java"],
                           helpers, helpers / "assembler-helper-build", 60, env)
        if compiled["exit_code"] != 0: raise RuntimeError(compiled["stderr"])
    selected = [case for case in cases if case["status"] == "not_run"]
    if args.max_tests: selected = selected[:args.max_tests]
    def worker(original):
        case = copy.deepcopy(original)
        try:
            case["status"] = run_case(case, suite, destination, driver, args.jdk.resolve(), helpers, args.timeout, env, asmtools, testng)
        except (OSError, ValueError) as error:
            case["status"] = "adapter_error"
            case["adapter_error"] = str(error)
        return case
    with ThreadPoolExecutor(max_workers=args.jobs) as workers:
        pending = {workers.submit(worker, case): case for case in selected}
        for index, future in enumerate(as_completed(pending), 1):
            case = pending[future]
            case.update(future.result())
            save()
            line = f"[{index}/{len(selected)}] {case['status']}: {case['id']}"
            print(line.encode("ascii", errors="backslashreplace").decode(), flush=True)
    save(force=True)
    print("Summary:", json.dumps(report["counts"]), flush=True)
    print("Report:", str(destination / "report.json").encode("ascii", errors="backslashreplace").decode())
    return 1 if any(case["status"] in ("failed", "timeout", "crashed", "adapter_error") for case in selected) else 0


if __name__ == "__main__": sys.exit(main())
