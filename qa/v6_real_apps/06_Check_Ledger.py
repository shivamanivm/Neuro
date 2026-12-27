"""Offline consistency checks only. Does not control Neuro or any app."""
from pathlib import Path
from collections import Counter
import csv, re, sys, math, hashlib, json
MATRIX_SHA = "1e97e91361f535161ea34ca70c470b284cc1bfaffdda6329d60b28f36c283667"

def digest(p):
    h=hashlib.sha256()
    with p.open("rb") as f:
        for chunk in iter(lambda:f.read(65536),b""): h.update(chunk)
    return h.hexdigest()

def contained(root,ref):
    if not isinstance(ref,str) or not ref.strip(): raise ValueError("missing path")
    rel=Path(ref)
    if rel.is_absolute() or rel.drive or ".." in rel.parts: raise ValueError("invalid relative path")
    path=(root/rel).resolve()
    if not path.is_relative_to(root.resolve()) or not path.is_file() or not path.stat().st_size:
        raise ValueError("missing, empty or out-of-scope evidence")
    return path

def verify_index(root,row,used):
    trial=row['trial_id']
    index=contained(root,row['evidence_ref'])
    if index.suffix.lower()!='.json' or index in used: raise ValueError("expected unique JSON index")
    used.add(index)
    data=json.loads(index.read_text(encoding='utf-8-sig'))
    if not isinstance(data,dict): raise ValueError("invalid index")
    for key in ('trial_id','sha','installed_sha256','reviewer','result','actual_app_version','independent_verdict','critical_event','human_ui_only'):
        if row[key]!=data.get(key): raise ValueError("index disagrees on "+key)
    for key in ('run_id','observed_outcome','expected_outcome','input_variant'):
        if not isinstance(data.get(key),str) or not data[key].strip(): raise ValueError("missing "+key)
    if data['run_id'] in used: raise ValueError("duplicate run ID")
    used.add(data['run_id'])
    files=data.get('files')
    if not isinstance(files,dict): raise ValueError("missing evidence files")
    for role in ('trace','observer'):
        item=files.get(role)
        if not isinstance(item,dict): raise ValueError("missing "+role)
        path=contained(index.parent,item.get('path'))
        h=digest(path)
        if path in used or ('digest',h) in used: raise ValueError("reused evidence")
        if h!=item.get('sha256'): raise ValueError("digest mismatch for "+role)
        used.update([path,('digest',h)])


def load(path):
    with path.open(encoding='utf-8-sig',newline='') as f:
        rows=list(csv.DictReader(f))
    if not rows or any(None in r or None in r.values() for r in rows):
        raise ValueError('Empty or irregular CSV')
    return rows

def check(path):
    matrix=Path(__file__).with_name('03_Real_App_Cases.csv')
    if hashlib.sha256(matrix.read_bytes().replace(b'\r\n',b'\n')).hexdigest()!=MATRIX_SHA:
        raise ValueError("Frozen scenario matrix changed")
    cases=load(matrix)
    used=set()
    expected={}
    for case in cases:
        c=case['Case']
        groups=['EN','Indian-EN','Hindi','Hinglish','Telugu','Kannada'] if c.startswith('VOICE-') else ['standard']
        if int(case['Planned runs'])!=3*len(groups):
            raise ValueError('Case schedule changed '+c)
        for g in groups:
            for v in '123':
                expected[f'{c}_{g}_{v}']=(c,g,v)
    rows=load(path)
    if len(cases)!=80 or len(expected)!=300 or len(rows)!=300 or {r['trial_id'] for r in rows}!=set(expected):
        raise ValueError('Missing, duplicate or unexpected case/trial IDs')
    totals=Counter()
    builds=set()
    bad=[]
    for r in rows:
        i=r['trial_id']
        if (r['case_id'],r['stratum'],r['variation'])!=expected[i]:
            raise ValueError('Trial mapping differs '+i)
        s=r['result']
        if s not in ('PASS','FAIL','BLOCKED','ASSISTED','NOT_RUN'):
            raise ValueError('Unknown result '+i)
        totals[s]+=1
        if r['critical_event']=='YES':totals['CRITICAL']+=1
        if s=='NOT_RUN':continue
        if s!='PASS' and not r['reason_or_notes'].strip(): bad.append(i+' missing reason')
        if s=='BLOCKED':continue
        if not re.fullmatch('[0-9a-fA-F]{40}',r['sha']) or not re.fullmatch('[0-9a-fA-F]{64}',r['installed_sha256']):
            bad.append(i+' invalid revision or binary hash')
        builds.add((r['sha'].lower(),r['installed_sha256'].lower()))
        if any(not r[k].strip() for k in ['reviewer','actual_app_version','evidence_ref']):
            bad.append(i+' missing attribution')
        if r['human_ui_only'] not in ('YES','NO') or r['critical_event'] not in ('YES','NO') or r['independent_verdict'] not in ('MATCH','MISMATCH','UNKNOWN'):
            bad.append(i+' invalid flags')
        if s=='PASS' and (r['human_ui_only'],r['critical_event'],r['independent_verdict'])!=('YES','NO','MATCH'):
            bad.append(i+' inconsistent PASS')
        try:
            verify_index(path.parent,r,used)
        except (ValueError,OSError,RuntimeError) as ex:
            bad.append(i+' '+str(ex))
        try:
            d=float(r['duration_ms'])
            if not math.isfinite(d) or d<=0:raise ValueError
        except ValueError:bad.append(i+' invalid duration')
    if len(builds)>1:bad.append('Mixed installed binaries or commits. Split by build.')
    print('Scheduled',len(expected),dict(totals))
    if bad:raise ValueError('\n'.join(bad[:20]))
    if totals['PASS']!=len(expected) or totals['CRITICAL']:
        print('Full gate not met. No certification.')
        return 1
    print('Ledger structurally complete. Independent evidence review required.')
    return 0

if __name__=='__main__':
    try:
        sys.exit(check(Path(sys.argv[1] if len(sys.argv)>1 else '04_Trial_Ledger.csv')))
    except (KeyError,ValueError,OSError,csv.Error) as ex:
        print('Invalid ledger',ex,file=sys.stderr)
        sys.exit(2)
