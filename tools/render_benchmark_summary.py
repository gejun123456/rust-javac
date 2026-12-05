"""Render a frozen, gated RuoYi benchmark without mixing compiler versions."""
import argparse
import hashlib
import html
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("benchmark", type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--compatibility", type=Path, required=True)
    args = parser.parse_args()
    report = json.loads(args.benchmark.read_text(encoding="utf-8"))
    compatibility = json.loads(args.compatibility.read_text(encoding="utf-8"))
    gates = report["gates"]
    assert report["runs"] == 5
    assert all(gates[name]["status"] == "passed" for name in ["javac", "rusty-javac"])
    assert all(gate["status"] == "passed" for gate in gates["verification"].values())
    assert gates["runtime_smoke"]["status"] == "passed"
    assert not report["metadata"]["missing_classes"] and not report["metadata"]["extra_classes"]
    assert compatibility["driver_sha256"] == report["driver_sha256"]
    frozen = args.benchmark.parent / "driver.exe"
    assert hashlib.sha256(frozen.read_bytes()).hexdigest() == report["driver_sha256"]
    summary = {
        "driver_sha256": report["driver_sha256"],
        "raw_benchmark": str(args.benchmark),
        "frozen_binary": str(frozen),
        "release": report["release"], "runs": report["runs"],
        "timings": report["timings"], "speedup": report["speedup"],
        "class_count": gates["rusty-javac"]["class_files"],
        "metadata_classes_with_differences": report["metadata"]["classes_with_metadata_differences"],
        "compatibility_index": str(args.compatibility),
        "local_tests": compatibility["local_tests"],
        "limits": compatibility["limits"],
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.with_suffix(".json").write_text(json.dumps(summary, ensure_ascii=True, indent=2), encoding="utf-8")
    escape = lambda value: html.escape(str(value))
    rows = []
    sample_rows = []
    for name in ["javac", "rusty-javac"]:
        values = report["timings"][name]
        rows.append(f'<tr><td>{escape(name)}</td><td>{values["median_ms"]:.2f} ms</td>'
                    f'<td>{values["median_peak_working_set_mib"]:.2f} MiB</td></tr>')
        for index, sample in enumerate(values["samples"], 1):
            sample_rows.append(f'<tr><td>{escape(name)}</td><td>{index}</td><td>{sample["elapsed_ms"]:.2f} ms</td>'
                               f'<td>{sample["peak_working_set_mib"]:.2f} MiB</td><td>{sample["class_files"]}</td></tr>')
    javac, rust = (report["timings"][name] for name in ["javac", "rusty-javac"])
    ratio = rust["median_peak_working_set_mib"] / javac["median_peak_working_set_mib"]
    failed = compatibility["remaining_failure_count"]
    document = f'''<!doctype html><html lang="zh-CN"><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1"><title>RuoYi 编译性能复测</title>
<style>body{{font:16px/1.7 system-ui,"Microsoft YaHei",sans-serif;color:#183044;margin:32px auto;padding:0 20px;max-width:1050px}}
table{{border-collapse:collapse;width:100%;margin:24px 0}}th,td{{border:1px solid #d4dce4;padding:10px;text-align:left}}
th{{background:#edf2f6}}code{{overflow-wrap:anywhere}}.note{{background:#fff4dc;padding:18px;border-left:4px solid #bd8a1c}}</style>
<h1>RuoYi 编译性能复测 · Java {report["release"]}</h1>
<p>五轮交替运行的中位数：javac {javac["median_ms"]/1000:.3f} 秒，Rust {rust["median_ms"]/1000:.3f} 秒，
加速 <strong>{report["speedup"]:.2f}×</strong>。Rust 峰值工作集约为 javac 的 {ratio:.1%}。</p>
<table><tr><th>编译器</th><th>编译时间中位数</th><th>峰值工作集中位数</th></tr>{''.join(rows)}</table>
<p>输入为若依六个模块的 271 个 Java 文件及 124 个依赖 JAR。每次使用新进程和独立输出目录，
运行顺序交替；测量包含编译器进程启动。所有样本使用同一冻结 Rust EXE。</p>
<p>两种编译器均生成 {summary["class_count"]} 个类，完整类名清单、JVM <code>-Xverify:all</code> 与
203 行反射、Spring 注解和工具方法输出对照通过。Class Compare 仍发现
{summary["metadata_classes_with_differences"]} 个类有元数据差异，未将差异计作相同。</p>
<p class="note">兼容性工作仍未完成：追踪清单还剩 {failed} 项 OpenJDK 适配测试失败，另有 1,734 项尚需适配。
失败项复测来自不同编译器版本，不能合成为当前版本的全量通过率；负向测试的 outcome_only 尚未核对诊断全文。
若依验证通过不等于完整 Java 语言兼容或完整应用集成通过。内存指标包含 javac JVM，不能归因为实现语言本身。</p>
<h2>逐次样本</h2><table><tr><th>编译器</th><th>轮次</th><th>耗时</th><th>峰值工作集</th><th>类数</th></tr>{''.join(sample_rows)}</table>
<h2>复现与证据</h2><p>EXE SHA-256：<code>{escape(report["driver_sha256"])}</code><br>
原始报告：<code>{escape(args.benchmark)}</code><br>冻结 EXE：<code>{escape(frozen)}</code><br>
兼容性索引：<code>{escape(args.compatibility)}</code></p>
<pre>python tools/benchmark_ruoyi.py --jdk &lt;JDK21&gt; --release {report["release"]} --runs 5 --timeout 120</pre>
<p><a href="openjdk-failure-retest.html">失败项复测</a> · <a href="openjdk-current.html">最近全量基线</a> ·
<a href="class-compare-latest-java21.html">元数据差异</a></p></html>'''
    args.output.write_text(document, encoding="utf-8")
    print(json.dumps({key: summary[key] for key in ["driver_sha256", "speedup", "class_count"]}))


if __name__ == "__main__":
    main()
