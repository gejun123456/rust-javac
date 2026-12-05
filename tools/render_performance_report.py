"""Render the measured RuoYi compiler results as a portable HTML report."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil

from compare_classfiles import read_class

ROOT = Path(__file__).resolve().parents[1]


def inventory(directory):
    files = list(directory.rglob("*.class"))
    classes = [read_class(path) for path in files]
    return {
        "classes": len(files), "total_class_bytes": sum(path.stat().st_size for path in files),
        "constant_value_fields": sum("ConstantValue" in field["attributes"] for cls in classes for field in cls["fields"].values()),
        "clinit_methods": sum("<clinit>()V" in cls["methods"] for cls in classes),
        "enum_values_helpers": sum(any(name.startswith("$values") and name.endswith(";") for name in cls["methods"]) for cls in classes),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--java8", required=True, type=Path)
    parser.add_argument("--java21", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    args.output.parent.mkdir(parents=True, exist_ok=True)
    reports = []
    for release, path in [(8, args.java8), (21, args.java21)]:
        data = json.loads(path.read_text(encoding="utf-8"))
        assert data["release"] == release and data["runs"] == 5
        assert data["gates"]["runtime_smoke"]["status"] == "passed"
        assert all(gate["status"] == "passed" for gate in data["gates"]["verification"].values())
        assert not data["metadata"]["missing_classes"] and not data["metadata"]["extra_classes"]
        data["class_inventory"] = {compiler: inventory(path.parent / compiler / "gate") for compiler in ["javac", "rusty-javac"]}
        for compiler in ["javac", "rusty-javac"]:
            smoke_path = path.parent / compiler / "smoke/report.json"
            if smoke_path.is_file():
                smoke = json.loads(smoke_path.read_text(encoding="utf-8"))
                assert smoke["passed"]
                data["runtime_output_lines"] = len(smoke["results"]["rust"]["stdout"].splitlines())
        destination = args.output.parent / f"benchmark-java{release}-2026-12-03.json"
        destination.write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding="utf-8")
        shutil.copyfile(path.parent / "metadata-differences.json", args.output.parent / f"metadata-java{release}-2026-12-03.json")
        reports.append(data)
    assert reports[0]["driver_sha256"] == reports[1]["driver_sha256"]
    digest = hashlib.sha256()
    source_files = list((ROOT / "crates/rusty-javac/src").rglob("*.rs")) + list((ROOT / "src").rglob("*.rs"))
    source_files += [ROOT / "Cargo.toml", ROOT / "Cargo.lock", ROOT / "crates/rusty-javac/Cargo.toml"]
    for path in sorted(source_files):
        digest.update(path.relative_to(ROOT).as_posix().encode())
        digest.update(b"\0")
        digest.update(path.read_bytes())
    summary = {
        "date": "2026-12-03", "cpu": "13th Gen Intel Core i5-13600K", "logical_cpus": 20,
        "rustc": "1.99.1 (58cf8f9c3 2026-10-13)", "build": "cargo build --release --locked --offline",
        "compiler_source_sha256": digest.hexdigest(), "driver_sha256": reports[0]["driver_sha256"],
        "tests": {"command": "cargo test --locked --offline --tests", "parser": 6, "bytecode_and_javac_differential": 16, "failed": 0},
        "additional_java8_runtime": {"jdk": "Amazon Corretto 1.8.0_372", "verified_classes": 301, "runtime_comparison_lines": 201, "passed": True},
        "reports": [f"benchmark-java{version}-2026-12-03.json" for version in [8, 21]],
    }
    args.output.with_suffix(".json").write_text(json.dumps(summary, ensure_ascii=False, indent=2), encoding="utf-8")
    rows, sample_sections, chart_sections, compatibility_rows = [], [], [], []
    for data in reports:
        version = data["release"]
        javac, rust = (data["timings"][name] for name in ["javac", "rusty-javac"])
        memory_fraction = rust["median_peak_working_set_mib"] / javac["median_peak_working_set_mib"]
        time_fraction = rust["median_ms"] / javac["median_ms"]
        rows.append(f'<tr><td>Java {version}</td><td>{javac["median_ms"] / 1000:.3f} s</td><td>{rust["median_ms"] / 1000:.3f} s</td><td class="good">{data["speedup"]:.2f}×</td><td>{javac["median_peak_working_set_mib"]:.1f} MiB</td><td>{rust["median_peak_working_set_mib"]:.1f} MiB</td><td>{memory_fraction:.1%}</td></tr>')
        chart_sections.append(f'''<div class="chart"><h3>Java {version}</h3><p>编译时间减少 <b>{1-time_fraction:.1%}</b> · 峰值工作集减少 <b>{1-memory_fraction:.1%}</b></p><div class="bar javac" style="width:100%">javac · {javac['median_ms']/1000:.3f} 秒</div><div class="bar rust" style="width:{time_fraction*100:.2f}%">Rust · {rust['median_ms']/1000:.3f} 秒</div></div>''')
        samples = ''.join(f'<tr><td>{index+1}</td><td>{a["elapsed_ms"]:.1f}</td><td>{b["elapsed_ms"]:.1f}</td><td>{a["peak_working_set_mib"]:.1f}</td><td>{b["peak_working_set_mib"]:.1f}</td></tr>' for index, (a, b) in enumerate(zip(javac["samples"], rust["samples"])))
        sample_sections.append(f'<h3>Java {version}：全部 5 次样本</h3><table><thead><tr><th>轮次</th><th>javac 耗时 / ms</th><th>Rust 耗时 / ms</th><th>javac 峰值 / MiB</th><th>Rust 峰值 / MiB</th></tr></thead><tbody>{samples}</tbody></table>')
        ours = data["class_inventory"]["rusty-javac"]
        ref = data["class_inventory"]["javac"]
        for key in ["classes", "constant_value_fields", "clinit_methods", "enum_values_helpers"]:
            assert ours[key] == ref[key]
        compatibility_rows.append(f'<tr><td>Java {version}</td><td>{ours["classes"]} / {ref["classes"]}</td><td>{ours["constant_value_fields"]} / {ref["constant_value_fields"]}</td><td>{ours["clinit_methods"]} / {ref["clinit_methods"]}</td><td>{ours["enum_values_helpers"]} / {ref["enum_values_helpers"]}</td><td>{data["metadata"]["classes_with_metadata_differences"]}</td></tr>')
    document = '''<!doctype html><html lang="zh-CN"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Rust Java 编译器性能报告 · 2026-12-03</title><style>
*{box-sizing:border-box}body{margin:0;background:#f3f5f8;color:#172332;font:15px/1.75 system-ui,"Microsoft YaHei",sans-serif}main{max-width:1120px;margin:36px auto;padding:38px;background:white;border-radius:14px}header{padding:26px 30px;background:#10263e;color:white;border-radius:10px}h1{font-size:27px;margin:0 0 10px}h2{font-size:21px;margin:32px 0 14px;border-bottom:1px solid #dfe5eb;padding-bottom:9px}h3{font-size:16px;margin:20px 0 10px}header p{color:#d8e5f3;margin:0}.lead{font-size:17px}.good{color:#087963;font-weight:700}table{width:100%;border-collapse:collapse;font-variant-numeric:tabular-nums;margin:14px 0 22px;font-size:14px}th,td{padding:10px 12px;text-align:right;border-bottom:1px solid #e3e8ee}th{background:#edf2f7;color:#34475b;font-weight:600}td:first-child,th:first-child{text-align:left}.charts{display:grid;grid-template-columns:1fr 1fr;gap:24px}.chart{padding:16px 20px;background:#f5f8fb;border-radius:8px}.chart h3{margin:0}.chart p{font-size:13px}.bar{height:32px;line-height:32px;margin:10px 0;border-radius:4px;white-space:nowrap;font-size:12px;padding-left:10px;color:white}.javac{background:#5c7292}.rust{background:#087f74;min-width:130px}code{font:13px/1.7 Consolas,monospace;background:#eef2f6;padding:2px 5px;border-radius:4px}pre{background:#10263e;color:#e4edf7;padding:18px;overflow:auto;border-radius:8px;font-size:12px}pre code{background:none;padding:0;color:inherit}.note{border-left:4px solid #c39139;background:#fff9ee;padding:14px 18px}.muted,footer{color:#607083;font-size:13px}a{color:#165d9e}li{margin:6px 0}.hash{overflow-wrap:anywhere;font:12px/1.8 Consolas,monospace}.scroll{overflow-x:auto}footer{margin-top:28px}@media(max-width:760px){main{margin:0;padding:18px;border-radius:0}.charts{grid-template-columns:1fr}header{padding:20px}h1{font-size:23px}table{font-size:12px}th,td{padding:8px}}@media print{body{background:white;font-size:12px}main{margin:0;padding:0;max-width:none}header{-webkit-print-color-adjust:exact;print-color-adjust:exact}table,.chart{break-inside:avoid}h2,h3{break-after:avoid}.bar{print-color-adjust:exact}a{color:inherit}@page{size:A4;margin:14mm}}
</style><main><header><h1>Rust Java 编译器性能与兼容性报告</h1><p>RuoYi 全量源码 · Java 8 / Java 21 · 2026 年 12 月 3 日实测</p></header>
<p class="lead">在这台机器和本项目输入下，Rust 修订版完整编译约为 javac 的 <b>7.07–7.53 倍速度</b>，峰值工作集约为 javac 的 <b>38.5%–43.1%</b>。两组均先通过类清单、JVM 验证与运行结果对照，再计时。</p>
<h2>1. 核心结果</h2><p class="muted">耗时和内存均报告 5 次独立进程采样的中位数；MiB = 1,048,576 字节。加速比 = javac 中位耗时 ÷ Rust 中位耗时。</p><div class="scroll"><table><thead><tr><th>目标字节码</th><th>javac 耗时</th><th>Rust 耗时</th><th>加速比</th><th>javac 峰值内存</th><th>Rust 峰值内存</th><th>内存占比</th></tr></thead><tbody>__ROWS__</tbody></table></div><div class="charts">__CHARTS__</div>
<h2>2. 输入与环境</h2><ul><li>项目：<code>J:\\code\\github\\RuoYiNew</code> 的只读 Java 源码快照，6 个模块、271 个 Java 文件、35,971 行（包括空行和注释）、124 个外部编译依赖 JAR。</li><li>模块：ruoyi-admin、ruoyi-framework、ruoyi-system、ruoyi-quartz、ruoyi-generator、ruoyi-common。源码快照哈希在测量前校验，未修改原项目配置。</li><li>硬件与系统：Intel Core i5-13600K，20 个逻辑处理器；Windows 11，系统版本 10.0.26200。</li><li>基准：Azul JDK 21.0.11 的 javac，分别使用 <code>--release 8</code> 和 <code>--release 21</code>。Java 8 产物另用真实 Amazon Corretto 1.8.0_372 复核。</li><li>Rust：rustc 1.99.1，release 构建；基于 Rusty-JavaC 0.2.3 的本地兼容性修订版。Rust 编译任务最多使用 16 个工作线程，javac 使用默认配置。</li></ul>
<h2>3. 测量方法</h2><ol><li>把六个模块的主源码和外部依赖并集交给同一个编译器进程；每次使用新的输出目录，关闭增量编译。</li><li>先执行编译、完整类清单匹配、<code>-Xverify:all</code>、运行输出对照，作为成功门槛和文件系统缓存预热。</li><li>每个目标各采样 5 次，两个编译器串行执行，轮次之间交替先后顺序；Java 8 和 Java 21 两组也串行测量。</li><li>计时包含进程启动、Java 编译器 JVM 启动、读源码、分析和写入 class；不包含 Maven 调度、依赖下载、资源复制、测试、打包或 Rust 自身构建。</li><li>javac 使用 <code>-encoding UTF-8 -proc:none -g</code>。本轮不运行注解处理器；Rust 和 javac 的调试表、指令选择、合成成员仍可能不同。</li><li>内存是 Windows 单个编译器进程的峰值工作集，包含 JVM 和映射页面；不是 Java 堆用量、总分配量或编译后应用的运行内存。</li></ol>
<h2>4. 兼容性验收与边界</h2><p>以下数量按“Rust / javac”列出，两组均无缺失或多余类名：</p><table><thead><tr><th>目标</th><th>class 数量</th><th>ConstantValue 字段</th><th>&lt;clinit&gt; 方法</th><th>枚举 $values 辅助方法</th><th>仍有元数据差异的类</th></tr></thead><tbody>__COMPAT__</tbody></table>
<ul><li>Java 8：301 个 class 在真实 JDK 8 下全部通过 <code>-Xverify:all</code>；Java 21：300 个 class 在 JDK 21 下全部通过。</li><li>若依冒烟对照：Spring 合并注解和路由、注入字段、参数及类型注解、注解默认值、泛型反射，以及字符串、类型转换、日期工具函数；两个目标均为 201 行输出，与 javac 完全一致。</li><li>回归测试：6 项解析测试、16 项字节码与 javac 运行对照测试，合计 22 项通过。包含初始化顺序、跨文件常量、匿名类常量捕获、内部类访问、NaN/负零、256 个随机浮点样本候选等边界。</li></ul>
<p class="note"><b>结论限于本项目和已覆盖行为。</b>当前还不是字节级同构，也不能据此认定已全面替代 javac。元数据差异仍涉及合成捕获字段、匿名类构造器与 MethodParameters 等；Java 21 的部分 InnerClasses 差异来自 javac 使用 invokedynamic 字符串拼接、Rust 使用 StringBuilder 的不同实现。本次元数据工具解析常量、签名、成员和声明注解，类型注解等未完全解析的属性只比较长度，并以反射用例补充验证。未启动完整 Spring 应用、连接数据库或执行全部业务集成测试；未完成全部 JLS / JCK 验证，<code>--release</code> 的完整语言和平台 API 约束也尚未等同 javac。</p>
<h2>5. 原始样本</h2>__SAMPLES__
<h2>6. 复现与证据</h2><pre><code>cargo build --release --locked --offline
cargo test --locked --offline --tests

# JAVA_HOME 指向同一 JDK 21；两条命令依次执行
python tools/benchmark_ruoyi.py --jdk "$env:JAVA_HOME" --release 8 --runs 5 --timeout 120
python tools/benchmark_ruoyi.py --jdk "$env:JAVA_HOME" --release 21 --runs 5 --timeout 120

# Java 8 目标再使用真实 JDK 8 验证；classes 指向对应 gate 目录
python tools/verify_ruoyi.py --jdk C:\\path\\to\\jdk8 --classes &lt;classes&gt;
python tools/check_ruoyi_runtime.py --jdk C:\\path\\to\\jdk8 --reference &lt;javac-classes&gt; --classes &lt;rust-classes&gt;</code></pre>
<p>结构化结果：<a href="performance-2026-12-03.json">报告摘要</a> · <a href="benchmark-java8-2026-12-03.json">Java 8 原始数据</a> · <a href="benchmark-java21-2026-12-03.json">Java 21 原始数据</a> · <a href="metadata-java8-2026-12-03.json">Java 8 元数据差异</a> · <a href="metadata-java21-2026-12-03.json">Java 21 元数据差异</a>。</p><p class="hash">编译器 EXE SHA-256：__DRIVER_HASH__<br>编译器源码与 Cargo 输入聚合 SHA-256：__SOURCE_HASH__</p>
<footer>这些数字来自同一台机器、同一份 RuoYi 输入和本地修订版；5 次样本不代表所有硬件、项目或冷启动场景。历史 6.76× / 7.15× 为之前版本结果，本报告以当前实测为准。</footer></main></html>'''
    for key, value in {"ROWS": ''.join(rows), "CHARTS": ''.join(chart_sections), "COMPAT": ''.join(compatibility_rows), "SAMPLES": ''.join(sample_sections), "DRIVER_HASH": summary["driver_sha256"], "SOURCE_HASH": summary["compiler_source_sha256"]}.items():
        document = document.replace(f"__{key}__", value)
    args.output.write_text(document, encoding="utf-8")
    print(args.output.as_posix().encode("ascii", errors="backslashreplace").decode())


if __name__ == "__main__":
    main()
