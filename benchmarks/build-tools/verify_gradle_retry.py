"""Check Gradle 8.14.3 adapter dispatch and recovery separately from timings."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile

import measure_edits as edits


def relay_one(listener, address):
    """Forward one real compile and close the client socket after its reply."""
    def frame(stream):
        with stream.makefile("rb") as data:
            size = data.read(4)
            if len(size) != 4:
                raise RuntimeError("Truncated frame")
            return size + data.read(int.from_bytes(size, "big"))

    host, port = address.split(":")
    with listener.accept()[0] as client, socket.create_connection((host, int(port)), 30) as worker:
        client.settimeout(30)
        worker.sendall(frame(client))
        client.sendall(frame(worker))


def verify(root, env):
    work = root / "sample project"
    src = work / "src/main/java"
    src.mkdir(parents=True)
    classes = work / "build/classes/java/main"
    argfile = work / "build/tmp/compileJava/java-compiler-args.txt"
    (work / "settings.gradle").write_text("rootProject.name = 'sample'\n")
    edits.build_adapter(work, Path(os.environ["JAVA_HOME"]))
    (src / "Other.java").write_text("public class Other {}")
    source = src / "Test.java"
    original = "public class Test { public int f(int value) { return value; } }"
    source.write_text(original)

    def run(environment, flag=None, *, direct=None, failure=None, cleaned=None, reused=None):
        command = edits.compile_command(None, edits.RETRY_ARM, True, root)
        if flag is not None:
            extra = (f"tasks.withType(JavaCompile).configureEach {{ options.compilerArgs.add('{flag}') }}\n"
                     if flag else "")
            (work / "build.gradle").write_text(edits.with_adapter(edits.BUILD + extra))
            command.insert(-1, "clean")
        result = subprocess.run(command, cwd=work, env=environment, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, timeout=120)
        marker = b"rust-javac direct worker sources="
        cleanup = b"rust-javac parallel cleanup classes="
        if (bool(result.returncode) != bool(failure) or (failure and failure not in result.stdout)
                or argfile.exists() != (direct is None)
                or result.stdout.count(marker) != int(direct is not None)
                or (reused is not None and (b"reused=true" in result.stdout) != reused)
                or result.stdout.count(cleanup) != int(cleaned is not None)
                or (cleaned is not None and cleanup + str(cleaned).encode() not in result.stdout)
                or (direct is not None and marker + str(direct).encode() not in result.stdout)):
            raise RuntimeError(result.stdout.decode(errors="replace"))

    offline = env.copy()
    del offline["RUST_JAVAC_WORKER"]
    run(offline, "")
    run(env, "-implicit:none")
    run(env, "-Werror", failure=b"-Werror")
    run(env, "-parameters", direct=2)
    method = edits.read_class(classes / "Test.class")["methods"]["f(I)I"]
    if method["attributes"].get("MethodParameters") != [["value", 0]]:
        raise RuntimeError("Incorrect -parameters output")

    good = edits.class_hashes(classes)
    source.write_text(original.replace("return value", "return value + 1"))
    address, token = env["RUST_JAVAC_WORKER"].split("/")
    rejected = dict(env, RUST_JAVAC_WORKER=f"{address}/{int(token, 16) ^ 1:064x}")
    run(rejected, direct=1, failure=b"authentication failed")
    if edits.class_hashes(classes) != good:
        raise RuntimeError("Failed worker request modified the previous classes")
    run(env, direct=1)
    if edits.class_hashes(classes) == good:
        raise RuntimeError("Incremental retry missed the edit")

    source.write_text(original)
    run(env, direct=1, reused=True)
    with socket.socket() as listener, ThreadPoolExecutor(1) as pool:
        listener.bind(("127.0.0.1", 0))
        listener.settimeout(30)
        listener.listen()
        proxied = dict(env, RUST_JAVAC_WORKER=f"127.0.0.1:{listener.getsockname()[1]}/{token}")
        for n in (2, 3):
            source.write_text(original.replace("return value", f"return value + {n}"))
            forwarded = pool.submit(relay_one, listener, address)
            run(proxied, direct=1, reused=False)
            forwarded.result()

    # Force a full rebuild with a removed package and an unrelated output.
    constant = src / "Constant.java"
    constant.write_text("public class Constant { public static final int N = 1; }")
    old = src / "obsolete/Old.java"
    old.parent.mkdir()
    old.write_text("package obsolete; public class Old {"
                   + "".join(f"static class Nested{i} {{}}" for i in range(130)) + "}")
    run(env, "-parameters", direct=4)
    marker = classes / "owned-elsewhere.txt"
    marker.write_text("preserve")
    constant.write_text("public class Constant { public static final int N = 2; }")
    old.unlink()
    run(env, direct=3, cleaned=134)
    if (marker.read_text() != "preserve" or (classes / "obsolete").exists()
            or len(edits.class_hashes(classes)) != 3):
        raise RuntimeError("Unexpected outputs after full rebuild")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scratch", type=Path, help="Existing directory for a temporary JDK and project")
    parser.add_argument("--rust", type=Path, default=Path(__file__).resolve().parents[2]
                        / "target/release/rust-javac.exe")
    args = parser.parse_args()
    rust = args.rust.resolve(strict=True)
    with tempfile.TemporaryDirectory(dir=args.scratch.resolve(strict=True)) as tmp:
        root = Path(tmp)
        shutil.copytree(os.environ["JAVA_HOME"], root / "jdk")
        shutil.copyfile(rust, root / "jdk/bin/javac.exe")
        with edits.server(rust, root) as env:
            verify(root, env)
    print("Gradle fallback, parameter names, worker rejection, rollback, retry and cleanup passed.")


if __name__ == "__main__":
    main()
