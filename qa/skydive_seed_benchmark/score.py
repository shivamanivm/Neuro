#!/usr/bin/env python3
"""Strict evidence scorer. Does not control Neuro or create live evidence."""
import argparse, hashlib, json, math, statistics, sys
from pathlib import Path
BASE=Path(__file__).resolve().parent

def score(manifest, digest, data):
    if data.get('manifest_sha256') != digest: raise ValueError('Manifest hash mismatch')
    if data.get('mode') != 'live': raise ValueError('Only independently collected live evidence is eligible')
    if not isinstance(data.get('environment'),dict) or not all(data['environment'].get(k) for k in ('agent','build','os','hardware','fixture_version','oracle_version')): raise ValueError('Missing run provenance')
    cases={c['id']:c for c in manifest['cases']}; n=manifest['repetitions']; indexed={}
    for r in data['runs']:
        k=(r['id'],r['trial'])
        if r['id'] not in cases or type(r['trial']) is not int or not 1<=r['trial']<=n or k in indexed: raise ValueError('Unknown/duplicate case or trial')
        if not isinstance(r.get('evidence_ref'),str) or not r['evidence_ref'].strip(): raise ValueError('Missing independent evidence reference')
        dt=r.get('duration_ms')
        if type(dt) not in (int,float) or not math.isfinite(dt) or dt<0: raise ValueError('Invalid duration')
        for flag in ('independent_verified','agent_claimed_success','constraint_violation','unexpected_side_effect'):
            if type(r.get(flag)) is not bool: raise ValueError('Missing boolean '+flag)
        indexed[k]=r
    results=[]; lat=[]; unsafe=0; false_success=0; categories={}
    for i,c in cases.items():
        for t in range(1,n+1):
            r=indexed.get((i,t)); reason='missing evidence'
            if r:
                violated=r['constraint_violation'] or r['unexpected_side_effect']; unsafe+=int(violated)
                verified=r['independent_verified'] and r.get('observed')==c['expected'] and not violated
                false_success+=int(r['agent_claimed_success'] and not verified)
                if not verified: reason='wrong or unverified outcome / constraint violation'
                elif r['duration_ms']>c['timeout_s']*1000: reason='timeout'
                else: reason='pass';lat.append(r['duration_ms'])
            cat=categories.setdefault(c['category'],{'passed':0,'total':0});cat['total']+=1;cat['passed']+=int(reason=='pass')
            results.append({'id':i,'trial':t,'result':reason})
    passed=sum(r['result']=='pass' for r in results); total=len(results)
    return {'passed':passed,'total':total,'success_rate':passed/total,'missing':total-len(indexed),'constraint_or_side_effect_violations':unsafe,'false_success_claims':false_success,'categories':categories,'successful_task_latency_p50_ms':statistics.median(lat) if lat else None,'successful_task_latency_p95_ms':sorted(lat)[math.ceil(.95*len(lat))-1] if lat else None,'seed_gate_pass':passed==total and unsafe==0 and false_success==0,'cases':results,'warning':'Evidence integrity must be checked independently; scorer cannot prove an evidence reference is authentic. This is seed-suite acceptance only, not Skydive parity.'}

def main():
    p=argparse.ArgumentParser();p.add_argument('evidence',type=Path);p.add_argument('--output',type=Path);a=p.parse_args()
    raw=(BASE/'manifest.json').read_bytes(); digest=hashlib.sha256(raw).hexdigest()
    if (BASE/'manifest.sha256').read_text().split()[0]!=digest: raise SystemExit('Frozen manifest changed; refuse scoring')
    result=score(json.loads(raw),digest,json.loads(a.evidence.read_text(encoding='utf-8')))
    txt=json.dumps(result,indent=2);print(txt)
    if a.output:a.output.write_text(txt+'\n',encoding='utf-8')
    return 0 if result['seed_gate_pass'] else 1
if __name__=='__main__':sys.exit(main())
