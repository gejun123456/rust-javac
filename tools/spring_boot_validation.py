"""Validate a completed set of Maven benchmark samples without retiming them."""
import hashlib
import json
import os
from pathlib import Path
import socket
import subprocess
import time
import urllib.request
import xml.etree.ElementTree as ET
import zipfile


def sha(path): return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def validate_report(base, jdk, maven, settings=None, run_tests=True):
    base, jdk, maven = map(lambda v: Path(v).resolve(), (base, jdk, maven))
    report_path = base / 'report.json'
    report = json.loads(report_path.read_text(encoding='utf-8-sig'))
    assert report['samples'] and all(v['exit_code'] == 0 for v in report['samples'])
    frozen = base / 'bin/rust-javac.exe' if os.name == 'nt' else base / 'bin/rust-javac'
    assert sha(frozen) == report['compiler_sha256']
    manifest = json.loads((base / 'input-manifest.json').read_text(encoding='utf-8'))
    if report['status'] == 'failed':
        backup = base / 'report-before-validation-retry.json'
        if not backup.exists(): backup.write_bytes(report_path.read_bytes())
        report['validation_retry'] = dict(previous_failure=report.get('error'),
            previous_report_sha256=sha(backup), measured_samples_reused_without_retiming=True)
    report['status'] = 'validating'
    def save(): report_path.write_text(json.dumps(report, indent=2) + '\n', encoding='utf-8')
    def check_inputs():
        for arm, files in manifest.items():
            assert {v: sha(base / arm / v) for v in files} == files, (arm, 'tracked source/config changed')
    check_inputs()
    env = {k: v for k, v in os.environ.items() if not k.startswith(('RUST_JAVAC_', 'RUSTY_JAVAC_'))}
    env['JAVA_HOME'] = str(jdk)
    env['PATH'] = str(jdk / 'bin') + os.pathsep + env['PATH']
    hidden = subprocess.CREATE_NO_WINDOW if os.name == 'nt' else 0
    try:
        if run_tests:
            for arm in ('javac', 'rust_process'):
                cmd = [str(maven), '-o', '-B', '-ntp']
                if settings: cmd += ['-s', str(Path(settings).resolve())]
                if arm != 'javac': cmd += ['-Dmaven.compiler.fork=true', '-Dmaven.compiler.executable=' + str(frozen), '-Dmaven.compiler.proc=none']
                cmd.append('test')
                log = base / 'logs' / ('official-tests-validated-' + arm + '.log')
                with log.open('wb') as out:
                    result = subprocess.run(cmd, cwd=base / arm, env=env, stdout=out, stderr=subprocess.STDOUT, timeout=480, creationflags=hidden)
                assert result.returncode == 0, 'Official tests failed: ' + str(log)
                totals = dict(tests=0, failures=0, errors=0, skipped=0)
                suites = []
                for xml in (base / arm / 'target/surefire-reports').glob('TEST-*.xml'):
                    suite = ET.parse(xml).getroot()
                    counts = {k: int(suite.attrib.get(k, 0)) for k in totals}
                    suites.append(dict(name=suite.attrib['name'], **counts))
                    for k, v in counts.items(): totals[k] += v
                totals['passed'] = totals['tests'] - totals['failures'] - totals['errors'] - totals['skipped']
                assert totals['passed'] > 0 and totals['failures'] == totals['errors'] == 0
                report['validation'][arm]['official_tests'] = dict(**totals, suites=suites, log_sha256=sha(log))
                print(f'official tests {arm}: {totals}', flush=True)
                save()
        for arm in ('javac', 'rust_process', 'rust_worker'):
            project = base / arm
            jars = list((project / 'target').glob('spring-petclinic-*.jar'))
            assert len(jars) == 1
            jar_path = jars[0]
            classes = {v.relative_to(project / 'target/classes').as_posix(): v for v in (project / 'target/classes').rglob('*.class')}
            with zipfile.ZipFile(jar_path) as jar:
                packaged = {v[len('BOOT-INF/classes/'):] for v in jar.namelist() if v.startswith('BOOT-INF/classes/') and v.endswith('.class')}
                assert packaged == classes.keys()
                for name, cls in classes.items():
                    assert jar.read('BOOT-INF/classes/' + name) == cls.read_bytes(), name
                    assert int.from_bytes(cls.read_bytes()[6:8], 'big') == 61, name
            report['validation'][arm].update(main_classes=len(classes), jar_sha256=sha(jar_path), boot_jar_classes_match=True)
            with socket.socket() as sock:
                sock.bind(('127.0.0.1', 0)); port = sock.getsockname()[1]
            log = base / 'logs' / ('http-' + arm + '.log')
            with log.open('wb') as stream:
                proc = subprocess.Popen([str(jdk / ('bin/java.exe' if os.name == 'nt' else 'bin/java')), '-Xverify:all', '-jar', str(jar_path),
                    '--server.address=127.0.0.1', '--server.port=' + str(port)], cwd=project, env=env,
                    stdout=stream, stderr=subprocess.STDOUT, creationflags=hidden)
                try:
                    deadline = time.monotonic() + 100
                    while time.monotonic() < deadline:
                        if proc.poll() is not None: raise RuntimeError('Boot JAR exited: ' + str(log))
                        try:
                            with urllib.request.urlopen(f'http://127.0.0.1:{port}/', timeout=2) as response:
                                if response.status == 200: break
                        except (OSError, TimeoutError): time.sleep(.3)
                    else: raise RuntimeError('Boot JAR startup timeout: ' + str(log))
                    checks = []
                    for url, needle in [('/', 'Welcome'), ('/owners?lastName=', 'Owners'), ('/owners/1', 'Owner Information'), ('/vets.html', 'Veterinarians')]:
                        with urllib.request.urlopen(f'http://127.0.0.1:{port}' + url, timeout=15) as response:
                            body = response.read().decode()
                            assert response.status == 200 and needle in body, (arm, url)
                            checks.append(dict(path=url, status=200, expected_text=needle, response_bytes=len(body)))
                    report['validation'][arm]['http'] = checks
                    report['validation'][arm]['jvm_verify_all'] = True
                finally:
                    proc.terminate()
                    try: proc.wait(timeout=15)
                    except subprocess.TimeoutExpired: proc.kill(); proc.wait()
            print(f'HTTP and JVM verification {arm}: 4 paths passed', flush=True)
            save()
        for folder in ('target/classes', 'target/test-classes'):
            first = {v.relative_to(base / 'rust_process' / folder).as_posix(): sha(v) for v in (base / 'rust_process' / folder).rglob('*.class')}
            second = {v.relative_to(base / 'rust_worker' / folder).as_posix(): sha(v) for v in (base / 'rust_worker' / folder).rglob('*.class')}
            assert first and first == second, ('worker/process bytecode mismatch', folder)
        report['worker_and_process_class_bytes_identical'] = True
        check_inputs()
        report['status'] = 'completed'
        report.pop('error', None)
    except BaseException as exc:
        report['status'] = 'failed'
        report['error'] = str(exc)
        raise
    finally:
        save()
    return report
