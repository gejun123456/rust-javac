"""Render the actual OpenJDK adapter outcomes without equating skips to passes."""
import argparse
import collections
import html
import json
from pathlib import Path

LABELS = {
    "passed": "完整通过当前适配检查", "outcome_only": "仅结果一致，未完整验证诊断",
    "failed": "对照失败", "crashed": "Rust 编译器崩溃", "timeout": "Rust 超时",
    "reference_incompatible": "参考环境／依赖未复现", "reference_timeout": "javac 参考超时",
    "unsupported": "适配器暂不支持", "not_run": "未运行", "adapter_error": "适配器错误",
}


def failure_kind(case):
    if case["status"] != "failed": return case["status"]
    for stage in case.get("action_results", []):
        actual = stage["results"].get("rust", {})
        if stage["kind"] == "compile":
            if stage["expected_failure"] and actual.get("exit_code") == 0: return "accepted_invalid_source"
            if not stage["expected_failure"] and actual.get("exit_code") != 0:
                text = actual.get("stderr", "")
                if "error[P" in text: return "parser_rejected_valid_source"
                if "error[L" in text: return "lowering_rejected_valid_source"
                return "codegen_rejected_valid_source"
        elif stage["kind"] == "runtime":
            if actual.get("exit_code") != 0: return "runtime_failure"
            ref = stage["results"].get("javac", {})
            if ref.get("normalized_stdout", ref.get("stdout")) != actual.get("normalized_stdout", actual.get("stdout")):
                return "runtime_output_difference"
        elif stage["kind"] == "verification" and actual.get("exit_code") != 0: return "invalid_bytecode_or_linkage"
    if case.get("class_inventory", {}).get("missing") or case.get("class_inventory", {}).get("extra"):
        return "class_inventory_difference"
    return "failed"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--followup", type=Path, action="append", default=[], help="separate newer-version results; never merged into baseline counts")
    args = parser.parse_args()
    report = json.loads(args.report.read_text(encoding="utf-8"))
    counts = collections.Counter(case["status"] for case in report["cases"])
    kinds = collections.Counter(failure_kind(case) for case in report["cases"] if case["status"] == "failed")
    baseline = json.loads(args.baseline.read_text(encoding="utf-8")) if args.baseline else None
    transitions = []
    if baseline:
        previous = {case["id"]: case for case in baseline["cases"] if case["status"] not in ("unsupported", "not_run")}
        for case in report["cases"]:
            if case["id"] in previous and previous[case["id"]]["status"] != case["status"]:
                transitions.append({"id": case["id"], "before": previous[case["id"]]["status"], "after": case["status"]})
    followups = []
    for path in args.followup:
        data = json.loads(path.read_text(encoding="utf-8"))
        if data["upstream"]["commit"] != report["upstream"]["commit"]: raise ValueError("follow-up upstream revision differs")
        followups.append({"report": str(path.resolve()), "utc": data.get("utc"), "driver_sha256": data.get("driver_sha256"), "counts": data["counts"],
                          "cases": [{"id": case["id"], "status": case["status"]} for case in data["cases"]],
                          **{key: data[key] for key in ("adapter_sha256", "source_selector_sha256", "stdout_policy_sha256", "diagnostic_output_policy_sha256") if key in data}})
    summary = {"upstream": report["upstream"], "driver_sha256": report.get("driver_sha256"), "counts": dict(counts),
               "full_suite_passed": report["full_suite_passed"], "failure_kinds": dict(kinds),
               "unsupported_reasons": report.get("unsupported_reasons", {}), "baseline_transitions": transitions,
               "raw_report": str(args.report.resolve()), "selection_baseline": report.get("selection_baseline"), "followups": followups,
               **{key: report[key] for key in ("adapter_sha256", "source_selector_sha256", "stdout_policy_sha256", "diagnostic_output_policy_sha256") if key in report}}
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.with_suffix(".json").write_text(json.dumps(summary, ensure_ascii=True, indent=2), encoding="utf-8")
    escape = lambda text: html.escape(str(text))
    rows = ''.join(f'<tr><td>{escape(LABELS.get(status, status))}</td><td>{count}</td></tr>' for status, count in counts.items())
    breakdown = ''.join(f'<tr><td>{escape(kind)}</td><td>{count}</td></tr>' for kind, count in kinds.most_common())
    details = []
    for case in report["cases"]:
        if case["status"] == "not_run": continue
        body = []
        for index, action in enumerate(case.get("action_results", []), 1):
            for compiler, result in action["results"].items():
                output = result.get("stdout", "") + result.get("stderr", "")
                body.append(f'<h4>{index}. {escape(action["kind"])} · {escape(compiler)} · exit={escape(result.get("exit_code"))}</h4><pre>{escape(output[:12000])}</pre>')
        reason = '; '.join(case.get("unsupported_reasons", [])) or failure_kind(case)
        details.append(f'<details data-status="{escape(case["status"])}"><summary>{escape(case["id"])} · {escape(LABELS.get(case["status"], case["status"]))}</summary>'
                       f'<p>{escape(case.get("summary", ""))}</p><p>{escape(reason)}</p>{"".join(body)}</details>')
    changes = ''.join(f'<tr><td>{escape(item["id"])}</td><td>{escape(item["before"])}</td><td>{escape(item["after"])}</td></tr>' for item in transitions)
    followup_rows = ''.join(f'<tr><td>{escape(case["id"])}</td><td>{escape(case["status"])}</td><td><code>{escape(item["driver_sha256"])}</code></td></tr>' for item in followups for case in item["cases"])
    run_rows = ''.join(f'<tr><td>{escape(item["utc"])}</td><td>{escape(json.dumps(item["counts"], ensure_ascii=False))}</td><td><code>{escape(item["driver_sha256"])}</code><br>适配器：<code>{escape(item.get("adapter_sha256", "未记录"))}</code><br>诊断策略：<code>{escape(item.get("diagnostic_output_policy_sha256", "未单独记录"))}</code></td></tr>' for item in followups)
    selection = ''
    if report.get("selection_baseline"):
        selection = f'<p class="note">本页主体仅包含从上一轮报告选择的 {len(report["cases"])} 项失败／异常复测，不是全量测试；更早已通过的项目没有在这一轮重新验证。原选择依据：<code>{escape(report["options"].get("failed_from"))}</code>。</p>'
    document = f'''<!doctype html><html lang="zh-CN"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>OpenJDK javac 测试基线</title><style>
body{{font:14px/1.65 system-ui,"Microsoft YaHei",sans-serif;margin:30px;color:#1a2b3c}}main{{max-width:1150px;margin:auto}}h1{{font-size:26px}}.note{{background:#fff4db;border-left:4px solid #b58825;padding:15px}}table{{border-collapse:collapse;width:100%;margin:20px 0}}td,th{{border:1px solid #dce2e7;padding:9px;text-align:left}}th{{background:#eef3f7}}details{{margin:10px 0;padding:10px;border:1px solid #dce2e7}}summary{{cursor:pointer;font-weight:600}}pre{{white-space:pre-wrap;overflow-wrap:anywhere;max-height:360px;overflow:auto;background:#f5f7f9;padding:12px;font-size:12px}}input,select{{font:inherit;padding:9px;margin:7px}}input{{width:min(650px,80%)}}code{{overflow-wrap:anywhere}}</style><main>
<h1>OpenJDK javac 测试基线</h1><p>固定版本 <code>{escape(report["upstream"]["tag"])}</code> · <code>{escape(report["upstream"]["commit"])}</code></p>
<p class="note"><b>尚未通过整套 OpenJDK 测试。</b>这是识别 jtreg 基础指令的适配器，不是完整 jtreg。通过只代表已执行的编译、类验证及运行对照通过；未完整核对 golden 诊断文本的负向测试单独计入 outcome_only。未支持、未运行、参考环境未复现均不计为通过。此结果不构成完整 Java 兼容性或性能达标证明。</p>
<p>编译器 EXE SHA-256：<code>{escape(report.get("driver_sha256"))}</code><br>原始日志：<code>{escape(args.report.resolve())}</code></p>
{selection}<h2>测试结果</h2><table><tr><th>状态</th><th>数量</th></tr>{rows}</table><h2>失败分类</h2><table><tr><th>分类</th><th>数量</th></tr>{breakdown}</table>
<h2>相对首批基线的状态变化</h2><table><tr><th>测试</th><th>此前</th><th>当前</th></tr>{changes}</table>
<h2>各轮独立复测记录</h2><p>每轮保留自己的编译器和选择范围，未合并成当前版本的全量通过率。</p><table><tr><th>UTC</th><th>结果计数</th><th>编译器 SHA-256</th></tr>{run_rows}</table><table><tr><th>测试</th><th>状态</th><th>编译器 SHA-256</th></tr>{followup_rows}</table>
<h2>逐项结果与诊断</h2><input id="search" placeholder="筛选测试路径、错误或关键字"><select id="status"><option value="">全部状态</option>{''.join(f'<option value="{escape(status)}">{escape(LABELS.get(status,status))}</option>' for status in counts)}</select>
<section>{''.join(details)}</section><script>function filter(){{let text=document.getElementById('search').value.toLowerCase(),status=document.getElementById('status').value;document.querySelectorAll('details').forEach(d=>d.hidden=(status&&d.dataset.status!==status)||!d.textContent.toLowerCase().includes(text));}}document.getElementById('search').addEventListener('input',filter);document.getElementById('status').addEventListener('change',filter);</script></main></html>'''
    args.output.write_text(document, encoding="utf-8")
    print(json.dumps(summary, ensure_ascii=True, indent=2))


if __name__ == "__main__": main()
