"""Capture sequential real Maven output with timestamps, then render a video replay.

The video labels itself as sequential captures replayed side by side at 1x.
These two demonstration builds do not replace the repeated benchmark samples.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import time
from PIL import Image, ImageDraw, ImageFont


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ('benchmark-dir', 'jdk', 'maven', 'output-dir'):
        p.add_argument('--' + name, type=Path, required=True)
    p.add_argument('--settings', type=Path)
    p.add_argument('--ffmpeg', default='ffmpeg')
    a = p.parse_args()
    report = json.loads((a.benchmark_dir / 'report.json').read_text(encoding='utf-8-sig'))
    assert report['status'] == 'completed'
    a.output_dir.mkdir(parents=True, exist_ok=False)
    rust = next((a.benchmark_dir / 'bin').glob('rust-javac*'))
    assert hashlib.sha256(rust.read_bytes()).hexdigest() == report['compiler_sha256']
    env = {k: v for k, v in os.environ.items() if not k.startswith(('RUST_JAVAC_', 'RUSTY_JAVAC_'))}
    env['JAVA_HOME'] = str(a.jdk.resolve())
    env['PATH'] = str(a.jdk.resolve() / 'bin') + os.pathsep + env['PATH']
    captures = {}
    for arm in ('javac', 'rust_process'):
        project = a.benchmark_dir / arm
        assert not subprocess.check_output(['git', '-C', str(project), 'status', '--porcelain', '--untracked-files=no']).strip()
        cmd = [str(a.maven.resolve()), '-o', '-B', '-ntp']
        if a.settings: cmd += ['-s', str(a.settings.resolve())]
        cmd += ['-DskipTests']
        if arm != 'javac':
            cmd += ['-Dmaven.compiler.fork=true', '-Dmaven.compiler.executable=' + str(rust.resolve()), '-Dmaven.compiler.proc=none']
        cmd += ['clean', 'package']
        start = time.perf_counter()
        proc = subprocess.Popen(cmd, cwd=project, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            text=True, encoding='utf-8', errors='replace', creationflags=subprocess.CREATE_NO_WINDOW if os.name == 'nt' else 0)
        events = []
        for line in proc.stdout:
            events.append(dict(seconds=time.perf_counter() - start, line=line.rstrip()))
        code = proc.wait()
        seconds = time.perf_counter() - start
        assert code == 0, events[-20:]
        captures[arm] = dict(seconds=seconds, exit_code=code, command=cmd, events=events)
        print(f'{arm}: {seconds:.3f}s', flush=True)
    recording = dict(kind='Actual stdout timestamp capture; sequential builds; side-by-side replay at original speed.',
        compiler_sha256=report['compiler_sha256'], revision=report['revision'], captures=captures)
    (a.output_dir / 'capture.json').write_text(json.dumps(recording, indent=2) + '\n', encoding='utf-8')
    fonts = {s: ImageFont.truetype('C:/Windows/Fonts/msyh.ttc', s) for s in (17, 19, 23, 28, 38, 48)}
    mono = ImageFont.truetype('C:/Windows/Fonts/consola.ttf', 17)
    fps, width, height = 24, 1280, 720
    maximum = max(v['seconds'] for v in captures.values())
    intro, outro = 4, 5
    duration = intro + maximum + outro
    output = a.output_dir / 'spring-boot-terminal-replay.mp4'
    video_log = (a.output_dir / 'ffmpeg.log').open('wb')
    encoder = subprocess.Popen([a.ffmpeg, '-hide_banner', '-loglevel', 'warning', '-f', 'rawvideo', '-pix_fmt', 'rgb24',
        '-s', f'{width}x{height}', '-r', str(fps), '-i', 'pipe:0', '-an', '-c:v', 'libx264', '-preset', 'fast', '-crf', '20',
        '-pix_fmt', 'yuv420p', '-movflags', '+faststart', str(output)], stdin=subprocess.PIPE, stderr=video_log)
    def label(d, x, y, text, size=23, color='#eef3fa'):
        d.text((x, y), text, font=fonts[size], fill=color)
    try:
        for frame in range(int(duration * fps)):
            t = frame / fps
            elapsed = max(0, t - intro)
            image = Image.new('RGB', (width, height), '#0e1725')
            d = ImageDraw.Draw(image)
            label(d, 40, 24, 'Spring Boot：只切换编译器', 38)
            label(d, 40, 80, '官方 Spring PetClinic · Java 源码 / POM 完全一致 · 30 业务 + 20 测试源文件', 19, '#a2b4ca')
            for index, arm in enumerate(('javac', 'rust_process')):
                x = 32 + index * 624
                data = captures[arm]
                color = '#79b8ff' if arm == 'javac' else '#ffb65e'
                done = elapsed >= data['seconds']
                label(d, x + 14, 127, '默认 javac' if arm == 'javac' else 'rust-javac', 28, color)
                label(d, x + 425, 127, f'{min(elapsed, data["seconds"]):.2f}s', 28, '#75e1a5' if done else color)
                d.rounded_rectangle((x, 177, x + 608, 620), 10, fill='#142236')
                lines = ['> mvnw clean package -o -DskipTests']
                if arm != 'javac':
                    lines += ['  -Dmaven.compiler.fork=true', '  -Dmaven.compiler.executable=/path/to/rust-javac', '  -Dmaven.compiler.proc=none']
                for j, line in enumerate(lines):
                    d.text((x + 13, 190 + j * 22), line, font=mono, fill=color)
                filtered = [v['line'] for v in data['events'] if v['seconds'] <= elapsed and
                    re.search(r'--- (clean|compiler|resources|jar|spring-boot)|Compiling \d+|BUILD SUCCESS|Tests are skipped|Recompiling|Nothing to compile|Total time:', v['line'])]
                for j, line in enumerate(filtered[-12:]):
                    line = re.sub(r' to target.*', '', line).replace('[INFO] ', '')
                    while len(line) > 58: line = line[:55] + '...'
                    d.text((x + 13, 300 + j * 23), line, font=mono, fill='#75e1a5' if 'SUCCESS' in line else '#d5dfed')
            if t < intro:
                label(d, 40, 638, '仅 Rust 一侧增加三个参数。下面为真实命令输出的原速回放。', 23, '#ffb65e')
            elif elapsed >= maximum:
                default, rust_seconds = [captures[v]['seconds'] for v in ('javac', 'rust_process')]
                saved = (1 - rust_seconds / default) * 100
                label(d, 40, 638, f'本次演示：{default:.2f}s → {rust_seconds:.2f}s；耗时减少 {saved:.1f}%（单次样本）', 23, '#ffb65e')
            else:
                label(d, 40, 638, '两次构建顺序执行；视频并排播放各自日志，不让编译器争抢 CPU。', 19, '#a2b4ca')
            label(d, 40, 685, '1× 原速日志回放，非屏幕录制 · 离线依赖已准备 · 跳过测试执行 · 另附 5 轮完整实测', 17, '#829ab6')
            encoder.stdin.write(image.tobytes())
        encoder.stdin.close()
        assert encoder.wait() == 0, 'ffmpeg encoding failed'
    finally:
        if encoder.poll() is None: encoder.kill(); encoder.wait()
        video_log.close()
    (a.output_dir / 'video.json').write_text(json.dumps(dict(path=str(output), duration_seconds=duration,
        width=width, height=height, fps=fps, single_demo_sample=True), indent=2), encoding='utf-8')
    print(output, flush=True)

if __name__ == '__main__': main()
