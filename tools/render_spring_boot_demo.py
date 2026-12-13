"""Render an explicitly labelled results animation from a measured JSON report.
This is a data animation, not a screen recording or parallel benchmark run.
"""
import argparse
import json
from pathlib import Path
import subprocess
from PIL import Image, ImageDraw, ImageFont


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--report', required=True, type=Path)
    p.add_argument('--output', required=True, type=Path)
    p.add_argument('--ffmpeg', default='ffmpeg')
    p.add_argument('--font', type=Path, default=Path('C:/Windows/Fonts/msyh.ttc'))
    a = p.parse_args()
    report = json.loads(a.report.read_text(encoding='utf-8-sig'))
    assert report['status'] == 'completed'
    a.output.parent.mkdir(parents=True, exist_ok=True)
    assert not a.output.exists(), 'Choose a fresh output path'
    width, height, fps = 1280, 720, 24
    fonts = {s: ImageFont.truetype(str(a.font), s) for s in (18, 21, 25, 30, 38, 46, 58)}
    bg, white, muted = '#0d1625', '#f2f5fa', '#9eb0c7'
    orange, blue = '#ffb45d', '#76b4ff'
    scenarios = [('clean_package', '干净构建并生成可运行 Boot JAR'), ('edit_package', '修改一个 Java 文件后重新打包')]
    scenes = []
    start = 6.0
    for key, title in scenarios:
        data = report['summary'][key]
        maximum = max(data[arm]['median_seconds'] for arm in ('javac', 'rust_process', 'rust_worker'))
        scenes.append((start, start + maximum + 3, key, title, maximum))
        start += maximum + 3
    duration = start + 7
    stderr = a.output.with_suffix('.ffmpeg.log').open('wb')
    proc = subprocess.Popen([a.ffmpeg, '-hide_banner', '-loglevel', 'warning', '-f', 'rawvideo',
        '-pix_fmt', 'rgb24', '-s', f'{width}x{height}', '-r', str(fps), '-i', 'pipe:0',
        '-an', '-c:v', 'libx264', '-preset', 'fast', '-crf', '20', '-pix_fmt', 'yuv420p',
        '-movflags', '+faststart', str(a.output)], stdin=subprocess.PIPE, stderr=stderr)
    def text(draw, xy, value, size=25, fill=white):
        draw.text(xy, value, font=fonts[size], fill=fill)
    try:
        for index in range(int(duration * fps)):
            t = index / fps
            img = Image.new('RGB', (width, height), bg)
            d = ImageDraw.Draw(img)
            d.rectangle((0, 0, 1280, 5), fill=orange)
            text(d, (58, 30), 'rust-javac', 30, orange)
            text(d, (268, 36), 'Spring PetClinic · 官方原始项目', 21, muted)
            text(d, (58, 668), '5 轮中位数耗时动画 · 各构建顺序执行 · 非并行编译录屏', 18, muted)
            if t < 6:
                text(d, (58, 130), '试用新编译器，需要改多少？', 46)
                text(d, (58, 220), 'Java 源码 0 修改   /   POM 0 修改', 38, orange)
                text(d, (58, 300), '保留原来的 Maven，只加三个命令参数', 30)
                d.rounded_rectangle((58, 365, 1220, 565), 16, fill='#17263a')
                lines = ['mvnw clean package -DskipTests', '  -Dmaven.compiler.fork=true', '  -Dmaven.compiler.executable=/path/to/rust-javac', '  -Dmaven.compiler.proc=none']
                for j, line in enumerate(lines): text(d, (83, 384 + j * 40), line, 25, blue if j else white)
                text(d, (58, 594), '30 个业务 Java 文件 + 20 个测试 Java 文件；本示例无需注解处理器', 21, muted)
            elif t < start:
                scene = next(s for s in scenes if s[0] <= t < s[1])
                begin, end, key, title, maximum = scene
                elapsed = max(0, t - begin)
                data = report['summary'][key]
                text(d, (58, 110), title, 38)
                text(d, (58, 172), '同一份源码与 POM · 离线依赖已准备 · 计入 Maven 启动和打包', 21, muted)
                for j, (arm, label, color) in enumerate([('javac', '默认 javac', blue), ('rust_process', 'Rust 独立进程', orange), ('rust_worker', 'Rust 常驻进程', orange)]):
                    y = 245 + j * 110
                    seconds = data[arm]['median_seconds']
                    text(d, (58, y), label, 25)
                    d.rounded_rectangle((330, y, 1090, y + 38), 8, fill='#1b2b40')
                    progress = min(elapsed, seconds) / maximum
                    if progress > .001:
                        d.rounded_rectangle((330, y, 330 + 760 * progress, y + 38), 8, fill=color)
                    text(d, (1110, y), f'{min(elapsed, seconds):.2f}s', 25, color)
                    if elapsed >= seconds and arm != 'javac':
                        saved = data[arm]['saved_percent_vs_default_javac']
                        text(d, (330, y + 46), f'耗时减少 {saved:.1f}%' if saved >= 0 else f'耗时增加 {-saved:.1f}%', 21, color)
            else:
                text(d, (58, 125), '先看真实节省，再决定是否切换', 46)
                y = 240
                for _, _, key, title, _ in scenes:
                    data = report['summary'][key]
                    saved = data['rust_process']['saved_percent_vs_default_javac']
                    text(d, (58, y), title, 25)
                    text(d, (58, y + 48), f"{data['javac']['median_seconds']:.2f}s → {data['rust_process']['median_seconds']:.2f}s   耗时减少 {saved:.1f}%", 38, orange)
                    y += 135
                text(d, (58, 535), '去掉三个参数即可回到默认 javac；无需 IntelliJ 插件', 25)
                text(d, (58, 584), '结果仅对应此项目与本机环境；测试执行和首次下载未计入耗时', 21, muted)
                text(d, (58, 620), 'Lombok / MapStruct 等注解处理器尚未支持', 21, muted)
            proc.stdin.write(img.tobytes())
        proc.stdin.close()
        if proc.wait() != 0: raise RuntimeError('ffmpeg failed; inspect its log')
    finally:
        if proc.poll() is None: proc.kill(); proc.wait()
        stderr.close()
    print(json.dumps(dict(path=str(a.output), duration_seconds=duration, fps=fps, width=width, height=height, kind='labelled measured-data animation, not a screen recording')))

if __name__ == '__main__': main()
