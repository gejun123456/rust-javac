"""Copy only Java sources/POMs, keeping the user's working tree read-only."""
import argparse
import copy
import hashlib
import json
from pathlib import Path
import shutil
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[1]
NS = {"m": "http://maven.apache.org/POM/4.0.0"}
ET.register_namespace("", NS["m"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("project", type=Path)
    parser.add_argument("--destination", type=Path, default=ROOT / "target/ruoyi-input")
    args = parser.parse_args()
    project, destination = args.project.resolve(), args.destination.resolve()
    destination.relative_to(ROOT)  # All generated files must stay in this workspace.
    destination.mkdir(parents=True, exist_ok=True)
    if (destination / "inventory.json").exists():
        parser.error("destination already prepared; choose a fresh --destination")
    pom = ET.parse(project / "pom.xml").getroot()
    modules = [node.text for node in pom.findall("m:modules/m:module", NS)]
    dependencies = {}
    inventory = []
    sources = []
    for module in modules:
        module_pom = ET.parse(project / module / "pom.xml").getroot()
        for dep in module_pom.findall("m:dependencies/m:dependency", NS):
            group = dep.findtext("m:groupId", namespaces=NS)
            artifact = dep.findtext("m:artifactId", namespaces=NS)
            if group != "com.ruoyi":
                dependencies.setdefault((group, artifact), copy.deepcopy(dep))
        java_sources = sorted((project / module / "src/main/java").rglob("*.java"))
        lines = 0
        for source in java_sources:
            relative = source.relative_to(project)
            output = destination / "source" / relative
            output.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source, output)
            content = output.read_bytes()
            lines += len(content.splitlines())
            sources.append({"path": str(output), "relative_path": relative.as_posix(),
                            "sha256": hashlib.sha256(content).hexdigest(), "bytes": len(content)})
        inventory.append({"module": module, "java_files": len(java_sources), "lines": lines})
        pom_copy = destination / "original-poms" / module / "pom.xml"
        pom_copy.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(project / module / "pom.xml", pom_copy)
    shutil.copyfile(project / "pom.xml", destination / "original-poms/pom.xml")
    for name in ("modules", "build", "dependencies"):
        child = pom.find(f"m:{name}", NS)
        if child is not None:
            pom.remove(child)
    pom.find("m:artifactId", NS).text = "ruoyi-compile-benchmark-deps"
    pom.find("m:packaging", NS).text = "jar"
    dependency_list = ET.SubElement(pom, f"{{{NS['m']}}}dependencies")
    dependency_list.extend(dependencies.values())
    ET.indent(pom)
    ET.ElementTree(pom).write(destination / "pom.xml", encoding="utf-8", xml_declaration=True)
    manifest = destination / "sources.txt"
    manifest.write_text("\n".join(entry["path"] for entry in sources) + "\n", encoding="utf-8")
    (destination / "inventory.json").write_text(json.dumps(
        {"project": str(project), "modules": inventory, "total_java_files": len(sources),
         "total_lines": sum(entry["lines"] for entry in inventory), "sources": sources,
         "dependency_note": "Union of external compile dependencies from all six module POMs; reactor sources are compiled together. This is a direct compiler comparison, not Maven build timing."},
        indent=2, ensure_ascii=False), encoding="utf-8")
    settings = '<settings xmlns="http://maven.apache.org/SETTINGS/1.2.0"><mirrors><mirror><id>benchmark-central</id><mirrorOf>*</mirrorOf><url>https://repo.maven.apache.org/maven2</url></mirror></mirrors></settings>'
    (destination / "settings.xml").write_text(settings, encoding="utf-8")
    print(json.dumps({"destination": str(destination), "modules": inventory,
                      "total_java_files": len(sources)}, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
