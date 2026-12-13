"""Compare an unchanged official Spring PetClinic checkout using Maven.

Dependencies must be prepared beforehand; every timed invocation runs offline.
The javac arm retains the project's default compiler API. Rust changes only
compiler properties, including explicit proc:none (no processor in this sample).
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import statistics
import subprocess
import sys
import time
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
from benchmark_single_file_workers import constant

ARMS = ('javac', 'rust_process', 'rust_worker')
EDIT = Path('src/main/java/org/springframework/samples/petclinic/system/WelcomeController.java')
CLASS = Path('target/classes/org/springframework/samples/petclinic/system/WelcomeController.class')

def sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()

def summary(values):
    return dict(samples_seconds=values, median_seconds=statistics.median(values),
                mean_seconds=statistics.mean(values), min_seconds=min(values), max_seconds=max(values))

def main():
    p = argparse.ArgumentParser(description=__doc__)
    for key in ('source', 'work-dir', 'jdk', 'maven', 'rust'):
        p.add_argument('--' + key, type=Path, required=True)
    p.add_argument('--settings', type=Path)
    p.add_argument('--rounds', type=int, default=5)
    p.add_argument('--noop-rounds', type=int, default=3)
    p.add_argument('--warmups', type=int, default=2)
    p.add_argument('--skip-tests', action='store_true')
    p.add_argument('--validate-existing', action='store_true', help='Validate preserved measurements without running them again')
    a = p.parse_args()
    if a.validate_existing:
        from spring_boot_validation import validate_report
        validate_report(a.work_dir, a.jdk, a.maven, a.settings, run_tests=not a.skip_tests)
        return
    assert a.rounds >= 3 and a.noop_rounds >= 3 and a.warmups >= 1
    base = a.work_dir.resolve()
    base.mkdir(parents=True, exist_ok=False)
    (base / 'logs').mkdir()
    (base / 'bin').mkdir()
    (base / 'harness').mkdir()
    for script in (__file__, Path(__file__).with_name('spring_boot_validation.py')):
        shutil.copy2(script, base / 'harness' / Path(script).name)
    frozen = base / 'bin' / a.rust.name
    shutil.copy2(a.rust, frozen)
    env = {k: v for k, v in os.environ.items() if not k.startswith(('RUST_JAVAC_', 'RUSTY_JAVAC_'))}
    env['JAVA_HOME'] = str(a.jdk.resolve())
    env['PATH'] = str(a.jdk.resolve() / 'bin') + os.pathsep + env['PATH']
    no_window = subprocess.CREATE_NO_WINDOW if os.name == 'nt' else 0
    revision = subprocess.check_output(['git', '-C', str(a.source), 'rev-parse', 'HEAD'], text=True).strip()
    dirty = subprocess.check_output(['git', '-C', str(a.source), 'status', '--porcelain', '--untracked-files=no'], text=True)
    assert not dirty, dirty
    tracked = subprocess.check_output(['git', '-C', str(a.source), 'ls-files', '-z']).decode().split('\0')
    tracked = [v for v in tracked if v]
    manifests = {}
    for arm in ARMS:
        path = base / arm
        subprocess.run(['git', 'clone', '--shared', '--quiet', str(a.source.resolve()), str(path)], check=True, capture_output=True)
        subprocess.run(['git', '-C', str(path), 'checkout', '--quiet', '--detach', revision], check=True)
        manifests[arm] = {v: sha(path / v) for v in tracked}
    assert manifests['javac'] == manifests['rust_process'] == manifests['rust_worker']
    (base / 'input-manifest.json').write_text(json.dumps(manifests, indent=2), encoding='utf-8')
    report = dict(status='in_progress', project='spring-projects/spring-petclinic', revision=revision,
        source_url='https://github.com/spring-projects/spring-petclinic/tree/' + revision,
        source_and_pom_identical=True, tracked_files=len(tracked),
        main_java_files=len(list((base / 'javac/src/main/java').rglob('*.java'))),
        test_java_files=len(list((base / 'javac/src/test/java').rglob('*.java'))),
        pom_sha256=sha(base / 'javac/pom.xml'), compiler_sha256=sha(frozen),
        jdk_release=(a.jdk / 'release').read_text(), platform=platform.platform(),
        protocol=dict(rounds=a.rounds, noop_rounds=a.noop_rounds, warmup_packages_per_arm=a.warmups,
            timed_downloads=False, timed_test_execution=False, timed_test_compilation=True,
            scope='Maven startup, original validation/resource/git metadata plugins, compile, JAR and Boot repackage; SBOM plugin skips itself in offline mode.',
            baseline='Original in-process javac; no forced fork or annotation-processing change.',
            rust='fork=true; executable=frozen rust-javac; proc=none; optional worker.',
            ordering='Rotating first arm each round; builds run sequentially.'),
        samples=[], summary={}, validation={}, commands={})
    def save():
        (base / 'report.json').write_text(json.dumps(report, indent=2) + '\n', encoding='utf-8')
    save()
    worker = subprocess.Popen([str(frozen), '--worker'], env=env, stdout=subprocess.PIPE,
        stderr=open(base / 'logs/worker-stderr.log', 'w'), text=True, creationflags=no_window)
    line = worker.stdout.readline().strip()
    assert line.startswith('RUST_JAVAC_WORKER='), line
    worker_env = dict(env, RUST_JAVAC_WORKER=line.split('=', 1)[1])
    report['worker_startup_in_measured_builds'] = False
    def command(arm, goals, tests=False):
        cmd = [str(a.maven.resolve()), '-o', '-B', '-ntp']
        if a.settings:
            cmd += ['-s', str(a.settings.resolve())]
        if not tests:
            cmd.append('-DskipTests')
        if arm != 'javac':
            cmd += ['-Dmaven.compiler.fork=true', '-Dmaven.compiler.executable=' + str(frozen), '-Dmaven.compiler.proc=none']
        return cmd + goals
    def build(arm, goals, label, measured=False, marker=None, tests=False):
        path = base / arm
        log = base / 'logs' / (label + '-' + arm + '.log')
        cmd = command(arm, goals, tests)
        report['commands'][arm] = cmd
        with log.open('wb') as stream:
            start = time.perf_counter()
            result = subprocess.run(cmd, cwd=path, env=worker_env if arm == 'rust_worker' else env,
                stdout=stream, stderr=subprocess.STDOUT, timeout=480, creationflags=no_window)
            elapsed = time.perf_counter() - start
        text = log.read_text(encoding='utf-8', errors='replace')
        entry = dict(arm=arm, scenario=label.rsplit('-', 1)[0], label=label, seconds=elapsed,
            exit_code=result.returncode, log_sha256=sha(log),
            compilations=re.findall(r'Compiling (\d+) source files[^\r\n]*', text),
            no_compile='Compiling ' not in text)
        if measured:
            report['samples'].append(entry)
        save()
        print(f'{label} {arm}: {elapsed:.3f}s exit={result.returncode}', flush=True)
        if result.returncode:
            raise RuntimeError(f'Build failed: {log}\n' + text[-3000:])
        if marker is not None:
            assert constant(path / CLASS) == marker, (arm, label, 'stale class')
        if 'package' in goals:
            jars = list((path / 'target').glob('spring-petclinic-*.jar'))
            assert len(jars) == 1
            with zipfile.ZipFile(jars[0]) as jar:
                own = {v.relative_to(path / 'target/classes').as_posix(): v for v in (path / 'target/classes').rglob('*.class')}
                packaged = {v[len('BOOT-INF/classes/'):] for v in jar.namelist() if v.startswith('BOOT-INF/classes/') and v.endswith('.class')}
                assert packaged == own.keys(), 'packaged class inventory mismatch'
                for name, cls in own.items():
                    assert jar.read('BOOT-INF/classes/' + name) == cls.read_bytes(), name
                    assert int.from_bytes(cls.read_bytes()[6:8], 'big') == 61, name
        return entry
    original = (base / 'javac' / EDIT).read_bytes()
    try:
        for n in range(a.warmups):
            for arm in ARMS[n % 3:] + ARMS[:n % 3]:
                build(arm, ['clean', 'package'], f'warmup-{n}')
        for scenario, goals, rounds in [
            ('clean_compile', ['clean', 'compile'], a.rounds),
            ('clean_package', ['clean', 'package'], a.rounds),
            ('edit_package', ['package'], a.rounds),
            ('noop_package', ['package'], a.noop_rounds),
        ]:
            for n in range(rounds):
                marker = None
                if scenario == 'edit_package':
                    marker = 70000 + n
                    edited = original.decode().replace('class WelcomeController {',
                        'class WelcomeController {\n\n\tprivate static final int BUILD_BENCHMARK_MARKER = ' + str(marker) + ';')
                    for arm in ARMS:
                        (base / arm / EDIT).write_bytes(edited.encode())
                    assert len({sha(base / arm / EDIT) for arm in ARMS}) == 1
                if scenario == 'noop_package':
                    marker = 70000 + a.rounds - 1
                for arm in ARMS[n % 3:] + ARMS[:n % 3]:
                    build(arm, goals, f'{scenario}-{n}', True, marker)
            report['summary'][scenario] = {}
            for arm in ARMS:
                values = [v['seconds'] for v in report['samples'] if v['scenario'] == scenario and v['arm'] == arm]
                report['summary'][scenario][arm] = summary(values)
            javac = report['summary'][scenario]['javac']['median_seconds']
            for arm in ARMS[1:]:
                stats = report['summary'][scenario][arm]
                stats['saved_percent_vs_default_javac'] = (1 - stats['median_seconds'] / javac) * 100
                stats['speedup_vs_default_javac'] = javac / stats['median_seconds']
            save()
        for arm in ARMS:
            (base / arm / EDIT).write_bytes(original)
            build(arm, ['clean', 'package'], 'restore-final')
            assert {v: sha(base / arm / v) for v in tracked} == manifests[arm]
            report['validation'][arm] = dict(tracked_files_restored=True,
                main_classes=len(list((base / arm / 'target/classes').rglob('*.class'))),
                test_classes=len(list((base / arm / 'target/test-classes').rglob('*.class'))),
                boot_jar_classes_match=True, class_major=61)
        save()
        from spring_boot_validation import validate_report
        report = validate_report(base, a.jdk, a.maven, a.settings, run_tests=not a.skip_tests)
        report['status'] = 'completed'
    except BaseException as exc:
        report['status'] = 'failed'
        report['error'] = str(exc)
        raise
    finally:
        for arm in ARMS:
            (base / arm / EDIT).write_bytes(original)
        subprocess.run([str(frozen), '--worker-stop'], env=worker_env, capture_output=True, timeout=15)
        try: worker.wait(timeout=15)
        except subprocess.TimeoutExpired: worker.terminate(); worker.wait()
        report['compiler_unchanged'] = sha(frozen) == report['compiler_sha256']
        save()
    print(json.dumps(report['summary'], indent=2), flush=True)

if __name__ == '__main__':
    main()
