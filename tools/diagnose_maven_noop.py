"""Diagnose Maven overhead using one directory and timestamped goals."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import statistics
import subprocess
import time


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ('project','maven','jdk','rust','output'):
        p.add_argument('--'+name,type=Path,required=True)
    p.add_argument('--settings',type=Path)
    p.add_argument('--rounds',type=int,default=3)
    p.add_argument('--clean',action='store_true',help='Measure clean package and require actual main/test compilation')
    a=p.parse_args()
    a.output.mkdir(parents=True,exist_ok=False)
    env={k:v for k,v in os.environ.items() if not k.startswith(('RUST_JAVAC_','RUSTY_JAVAC_'))}
    env['JAVA_HOME']=str(a.jdk.resolve())
    env['PATH']=str(a.jdk.resolve()/'bin')+os.pathsep+env['PATH']
    files=list((a.project/'src').rglob('*'))+[a.project/'pom.xml']
    pin={str(v):hashlib.sha256(v.read_bytes()).hexdigest() for v in files if v.is_file()}
    result=dict(scope='Same directory, unchanged source/config files, compiler selection changes only by command properties. Timestamp intervals include setup before the next heading; these are diagnostic intervals, not exact profiler spans.',clean=a.clean,samples=[],summary={})
    for n in range(a.rounds):
        for arm in (('javac','rust') if n%2==0 else ('rust','javac')):
            cmd=[str(a.maven.resolve()),'-o','-B','-ntp','-DskipTests']
            if a.settings: cmd+=['-s',str(a.settings.resolve())]
            if arm=='rust': cmd+=['-Dmaven.compiler.fork=true','-Dmaven.compiler.proc=none','-Dmaven.compiler.executable='+str(a.rust.resolve())]
            cmd+=['clean','package'] if a.clean else ['package']
            start=time.perf_counter()
            proc=subprocess.Popen(cmd,cwd=a.project,env=env,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,text=True,encoding='utf-8',errors='replace',creationflags=subprocess.CREATE_NO_WINDOW if os.name=='nt' else 0)
            events=[]
            with (a.output/f'{n}-{arm}.log').open('w',encoding='utf-8') as log:
                for line in proc.stdout:
                    stamp=time.perf_counter()-start
                    log.write(line)
                    if re.search(r'--- |Nothing to compile|Compiling \d+|BUILD SUCCESS|Total time:',line):
                        events.append(dict(seconds=stamp,line=line.strip()))
            code=proc.wait()
            elapsed=time.perf_counter()-start
            assert code==0, (n,arm,code)
            if a.clean:
                counts=[int(m[1]) for v in events if (m:=re.search(r'Compiling (\d+) source files',v['line']))]
                assert counts==[30,20],events
            else:
                assert sum('Nothing to compile' in v['line'] for v in events)==2,events
                assert not any(re.search(r'Compiling \d+',v['line']) for v in events),events
            points=[(0,'launcher_and_project')]
            for event in events:
                match=re.search(r'--- (\S+) ',event['line'])
                if match: points.append((event['seconds'],match[1]))
            points.append((elapsed,'end'))
            intervals={name:points[i+1][0]-stamp for i,(stamp,name) in enumerate(points[:-1])}
            entry=dict(arm=arm,round=n,seconds=elapsed,exit_code=code,events=events,intervals_seconds=intervals)
            result['samples'].append(entry)
            (a.output/'report.json').write_text(json.dumps(result,indent=2)+'\n',encoding='utf-8')
            print(n,arm,round(elapsed,3),{k:round(v,3) for k,v in intervals.items()},flush=True)
    for arm in ('javac','rust'):
        entries=[v for v in result['samples'] if v['arm']==arm]
        result['summary'][arm]=dict(median_seconds=statistics.median(v['seconds'] for v in entries),
            intervals_median_seconds={k:statistics.median(v['intervals_seconds'][k] for v in entries) for k in entries[0]['intervals_seconds']})
    assert all(hashlib.sha256(Path(v).read_bytes()).hexdigest()==h for v,h in pin.items())
    result['source_and_pom_unchanged']=True
    (a.output/'report.json').write_text(json.dumps(result,indent=2)+'\n',encoding='utf-8')
    print(json.dumps(result['summary'],indent=2),flush=True)

if __name__=='__main__': main()
