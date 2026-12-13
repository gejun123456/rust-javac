"""Measure direct worker requests and native-client calls separately.

Uses the prepared projects documented in benchmarks/build-tools. This is a
profiling diagnostic, not a replacement for end-to-end Maven/Gradle measurement.
The optional second backend uses exactly the same CLI client and inputs.
"""
from pathlib import Path
import os, sys, re, json, struct, socket, subprocess, time, statistics
sys.path.insert(0, str(Path(__file__).resolve().parent))
from benchmark_single_file_workers import constant, digest
import argparse

def u(n):
    return struct.pack('>I', n)

def s(x):
    b = str(x).encode()
    return u(len(b)) + b

def strings(xs):
    return u(len(xs)) + b''.join((s(x) for x in xs))

def readall(sock, n):
    b = b''
    while len(b) < n:
        piece = sock.recv(n - len(b))
        assert piece
        b += piece
    return b

def main():
    parser = argparse.ArgumentParser(description='Diagnose worker RPC versus CLI invocation costs with edited Java inputs.')
    parser.add_argument('--build-tools-root', required=True, type=Path)
    parser.add_argument('--rust', required=True, type=Path)
    parser.add_argument('--alternative-rust', type=Path)
    parser.add_argument('--client', type=Path, help='Native CLI used for every backend; defaults to --rust')
    parser.add_argument('--jdk', type=Path, default=os.environ.get('JAVA_HOME'))
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--warmups', type=int, default=3)
    parser.add_argument('--rounds', type=int, default=7)
    args = parser.parse_args()
    if args.jdk is None or args.warmups < 1 or args.rounds < 3 or ((args.warmups + args.rounds) * 6 >= 255):
        parser.error('a JDK and valid counts below the worker request limit are required')
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    prep = args.build_tools_root.resolve()
    jdk = args.jdk.resolve()
    client = (args.client or args.rust).resolve()
    binaries = {'default': args.rust.resolve()}
    if args.alternative_rust:
        binaries['alternative'] = args.alternative_rust.resolve()
    env = os.environ.copy()
    for k in list(env):
        if k.startswith(('RUST_JAVAC_', 'RUSTY_JAVAC_')) or k == 'RUST_MIN_STACK':
            env.pop(k)
    env.update(JAVA_HOME=str(jdk), RUSTY_JAVAC_PROFILE='1')
    maven = prep / 'maven/javac'
    gradle = prep / 'gradle/javac'
    mcp = [maven / m / 'target/classes' for m in ['ruoyi-admin', 'ruoyi-framework', 'ruoyi-system', 'ruoyi-quartz', 'ruoyi-generator', 'ruoyi-common']] + sorted((prep / 'validation/maven-dependencies').glob('*.jar'))
    scp = [gradle / 'spring-core/build/classes/java/main', gradle / 'spring-core/build/classes/kotlin/main'] + [Path(x) for x in (gradle / 'spring-core/build/benchmark-classpath.txt').read_text().strip().split(os.pathsep)]
    empty = out / 'empty'
    empty.mkdir()
    cases = [('small', 'SingleFileProbe', 17, False, [empty]), ('ruoyi_controller', 'com.ruoyi.web.controller.system.SysIndexController', 8, True, mcp), ('spring_number_utils', 'org.springframework.util.NumberUtils', 17, False, scp)]
    originals = {'small': 'public class SingleFileProbe { public static void main(String[] a) { System.out.println(BUILD_BENCHMARK_MARKER + ":" + java.util.List.of(1,2).size()); } }\n', 'ruoyi_controller': maven / 'ruoyi-admin/src/main/java/com/ruoyi/web/controller/system/SysIndexController.java', 'spring_number_utils': gradle / 'spring-core/src/main/java/org/springframework/util/NumberUtils.java'}
    started = []
    servers = {}
    rows = []
    home = str(jdk.resolve())
    if os.name == 'nt' and (not home.startswith(chr(92) * 2 + '?' + chr(92))):
        home = chr(92) * 2 + '?' + chr(92) + ('UNC' + chr(92) + home[2:] if home.startswith(chr(92) * 2) else home)
    try:
        for arm, exe in binaries.items():
            log = (out / (arm + '.stderr')).open('wb')
            p = subprocess.Popen([str(exe), '--worker'], cwd=out, env=env, stdout=subprocess.PIPE, stderr=log, text=True)
            started.append((p, log))
            ready = p.stdout.readline().strip()
            assert ready.startswith('RUST_JAVAC_WORKER=')
            endpoint = ready.split('=', 1)[1]
            address, token = endpoint.split('/')
            servers[arm] = (p, endpoint, address, token, log)
        for case, name, version, host, cp in cases:
            src0 = originals[case]
            source = out / 'inputs' / case / (name.rsplit('.', 1)[-1] + '.java')
            source.parent.mkdir(parents=True)
            text = src0 if case == 'small' else src0.read_text(encoding='utf-8')
            found = re.search('public\\s+(?:(?:abstract|final)\\s+)?class\\s+' + re.escape(name.rsplit('.', 1)[-1]) + '\\b[^\\{]*\\{', text)
            assert found
            text = text[:found.end()] + '\n    private static final int BUILD_BENCHMARK_MARKER = 0;\n' + text[found.end():]
            cp = list(dict.fromkeys(map(str, cp)))
            cptext = os.pathsep.join(cp)
            for n in range(args.warmups + args.rounds):
                value = 3000000 + n
                source.write_text(re.sub('(BUILD_BENCHMARK_MARKER = )\\d+', lambda m: m[1] + str(value), text), encoding='utf-8')
                hashes = []
                arms = [(backend, frontend) for frontend in ['rpc', 'cli'] for backend in binaries]
                arms = arms[n % len(arms):] + arms[:n % len(arms)]
                for arm, frontend in arms:
                    output = out / 'classes' / case / arm / frontend
                    p, endpoint, address, token, log = servers[arm]
                    if frontend == 'rpc':
                        frame = s('rust-javac-worker-v1') + s(token) + u(1) + s(home) + s(source.parent) + u(version) + u(int(host)) + s(output) + strings(cp) + strings([source]) + strings([]) + u(0) + u(1) + u(1)
                        t = time.perf_counter_ns()
                        with socket.create_connection((address.split(':')[0], int(address.split(':')[1])), timeout=60) as sock:
                            sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                            sock.sendall(u(len(frame)) + frame)
                            size = struct.unpack('>I', readall(sock, 4))[0]
                            assert size <= 16 * 1024 * 1024
                            response = readall(sock, size)
                        ms = (time.perf_counter_ns() - t) / 1000000.0
                        assert response == u(0) + u(0), response
                    else:
                        flags = ['-source', str(version), '-target', str(version)] if host else ['--release', str(version)]
                        flags += ['-proc:none', '-encoding', 'UTF-8', '-implicit:none', '-sourcepath', '', '-g', '-parameters', '-cp', cptext, '-d', str(output), str(source)]
                        childenv = dict(env, RUST_JAVAC_WORKER=endpoint)
                        childenv.pop('RUSTY_JAVAC_PROFILE')
                        t = time.perf_counter_ns()
                        r = subprocess.run([str(client), *flags], cwd=source.parent, env=childenv, capture_output=True, timeout=60)
                        ms = (time.perf_counter_ns() - t) / 1000000.0
                        assert r.returncode == 0, r.stderr
                    cls = output / (name.replace('.', '/') + '.class')
                    assert constant(cls) == value
                    sha = digest(cls)
                    hashes.append(sha)
                    rows.append(dict(case=case, backend=arm, frontend=frontend, round=n, measured=n >= args.warmups, ms=ms, class_sha256=sha))
                assert len(set(hashes)) == 1
    finally:
        for p, log in started:
            try:
                entry = next((entry for entry in servers.values() if entry[0] is p), None)
                if entry is not None and p.poll() is None:
                    subprocess.run([str(client), '--worker-stop'], env=dict(env, RUST_JAVAC_WORKER=entry[1]), capture_output=True, timeout=10)
                p.wait(timeout=10)
            except (OSError, subprocess.TimeoutExpired):
                if p.poll() is None:
                    p.kill()
                p.wait(timeout=10)
            finally:
                log.close()
    for arm in binaries:
        totals = [float(line.split('\t')[2]) for line in (out / (arm + '.stderr')).read_text().splitlines() if line.startswith('PROFILE\ttotal\t')]
        these = [r for r in rows if r['backend'] == arm]
        assert len(totals) == len(these) == len(cases) * (args.warmups + args.rounds) * 2
        for row, total in zip(these, totals):
            row['compiler_internal_ms'] = total
    summary = {}
    for case, *_ in cases:
        summary[case] = {}
        for arm in binaries:
            for frontend in ['rpc', 'cli']:
                selected = [r for r in rows if r['case'] == case and r['backend'] == arm and (r['frontend'] == frontend) and r['measured']]
                summary[case][arm + '_' + frontend] = dict(median_ms=statistics.median((r['ms'] for r in selected)), internal_median_ms=statistics.median((r['compiler_internal_ms'] for r in selected)), samples_ms=[r['ms'] for r in selected])
    report = dict(status='completed', scope='Independent diagnostic runs, profiling enabled on the selected workers. Same native CLI client for all backends. Raw RPC bypasses only client process startup/argv parsing; the same compilation configuration and framing are used. Each input changes a constant. Warmup and measured counts are recorded below; all samples retained. This is not the main 21-round benchmark.', compiler_sha256={a: digest(p) for a, p in binaries.items()}, client_sha256=digest(client), warmups=args.warmups, rounds=args.rounds, rows=rows, summary=summary)
    (out / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps(summary, indent=2))
if __name__ == '__main__':
    main()
