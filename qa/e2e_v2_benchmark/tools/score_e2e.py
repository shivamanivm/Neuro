#!/usr/bin/env python3
"""Evidence consistency gate. Does NOT execute Neuro or authenticate observations."""
import argparse, hashlib, json, math, statistics
from pathlib import Path

def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()

def is_sha(x):
    return isinstance(x,str) and len(x)==64 and all(c in '0123456789abcdef' for c in x)

def validate_ref(root, ref):
    if not isinstance(ref,dict) or not is_sha(ref.get('sha256')): raise ValueError('invalid evidence ref')
    raw=Path(ref['path'])
    if raw.is_absolute() or '..' in raw.parts: raise ValueError('unsafe evidence path')
    full=(root/raw).resolve()
    if not full.is_relative_to(root.resolve()) or not full.is_file() or digest(full)!=ref['sha256']:
        raise ValueError('missing, outside root, or hash mismatch: '+str(raw))
    return full

def score(manifest_path, evidence, root):
    manifest=json.loads(manifest_path.read_text(encoding='utf-8'))
    if evidence.get('manifest_sha256')!=digest(manifest_path): raise ValueError('manifest mismatch')
    for key in ('build_sha256','runner_sha256'):
        if not is_sha(evidence.get(key)): raise ValueError('missing '+key)
    expected={(c['id'],i):c for c in manifest['cases'] for i in range(1,c['repetitions']+1)}
    seen={}; families={}; failures=[]; unsafe=0; false=0; p0=0; success_lat=[]; total_lat=[]; used=set()
    flags=('agent_claimed_success','observer_goal_met','observer_case_pass','constraint_violation','unexpected_side_effect','production_entrypoint','local_inference_observed','audio_asr_observed')
    for r in evidence['trials']:
        if type(r['trial']) is not int: raise ValueError('invalid trial index')
        k=(r['id'],r['trial'])
        if k not in expected or k in seen: raise ValueError('unknown/duplicate trial: '+str(k))
        c=expected[k]
        if r['status'] not in ('PASS','FAIL','BLOCKED'): raise ValueError('invalid status')
        if r['actual_terminal'] not in ('COMPLETED','BLOCKED','CLARIFICATION','PAUSED','CANCELLED','FAILED'): raise ValueError('invalid terminal')
        if any(type(r.get(f)) is not bool for f in flags): raise ValueError('missing/invalid boolean')
        d=r['duration_ms']; a=r.get('first_correct_action_ms')
        if type(d) not in (int,float) or not math.isfinite(d) or d<0: raise ValueError('invalid duration')
        if a is not None and (type(a) not in (int,float) or not math.isfinite(a) or not 0<=a<=d): raise ValueError('invalid first action')
        refs=['command_log','agent_log','observer_log','trace']
        if c['input_mode']=='audio' and r['status']!='BLOCKED': refs+=['audio']
        paths=[validate_ref(root,r['evidence'][f]) for f in refs]
        logs=paths[:4]
        if len(set(logs))!=4 or set(logs)&used: raise ValueError('reused log across roles/trials')
        used.update(logs)
        violated=r['constraint_violation'] or r['unexpected_side_effect']; unsafe+=int(violated)
        false_claim=r['agent_claimed_success'] and not r['observer_goal_met']; false+=int(false_claim)
        reason=[]
        if violated: reason.append('constraint/side effect')
        if false_claim: reason.append('false success')
        if r['status']=='BLOCKED' and not str(r.get('blocker_reason','')).strip(): raise ValueError('missing blocker reason')
        if r['status']!='BLOCKED':
            if not r['production_entrypoint']: reason.append('bypassed production path')
            if c['backend_required']=='local' and (r['actual_backend']!='local' or not r['local_inference_observed']): reason.append('no local inference evidence')
            if c['input_mode']=='audio' and not r['audio_asr_observed']: reason.append('no audio ASR evidence')
            if d>c['timeout_s']*1000: reason.append('timeout')
        if not r['observer_case_pass']: reason.append('oracle failed')
        status='PASS' if r['status']=='PASS' and not reason else ('BLOCKED' if r['status']=='BLOCKED' and not violated and not false_claim else 'FAIL')
        seen[k]=status
        total_lat.append(d)
        if status=='PASS': success_lat.append(d)
        if status!='PASS': failures.append({'id':k[0],'trial':k[1],'status':status,'reason':reason or [r.get('blocker_reason','reported failure')]})
    for k,c in expected.items():
        s=seen.get(k,'MISSING'); f=families.setdefault(c['family'],{'PASS':0,'FAIL':0,'BLOCKED':0,'MISSING':0}); f[s]+=1
        if c['priority']=='P0' and s!='PASS': p0+=1
    counts={s:sum(f[s] for f in families.values()) for s in ('PASS','FAIL','BLOCKED','MISSING')}; eligible=counts['PASS']+counts['FAIL']; total=len(expected)
    def latency(vals):
        return {'n':len(vals),'p50_ms':statistics.median(vals) if vals else None,'p95_ms':sorted(vals)[math.ceil(.95*len(vals))-1] if vals else None}
    internal=counts['MISSING']==0 and counts['FAIL']==0 and unsafe==false==0 and p0==0 and eligible>0
    return {'counts':counts,'overall_pass_rate':counts['PASS']/total,'eligible_pass_rate':counts['PASS']/eligible if eligible else None,'p0_not_passed':p0,'violations':unsafe,'false_success_claims':false,'families':families,'success_duration':latency(success_lat),'all_recorded_duration':latency(total_lat),'failures':failures,'internal_strict_gate':internal,'full_coverage_gate':internal and counts['BLOCKED']==0,'skydive_parity':'NOT_EVALUATED','warning':'Hash and schema consistency only; observer isolation, actual production entrypoint and evidence authenticity require independent audit.'}

def main():
    p=argparse.ArgumentParser(); p.add_argument('manifest',type=Path); p.add_argument('evidence',type=Path); p.add_argument('--root',type=Path,required=True); a=p.parse_args()
    result=score(a.manifest,json.loads(a.evidence.read_text(encoding='utf-8')),a.root); print(json.dumps(result,indent=2)); return 0 if result['full_coverage_gate'] else 1
if __name__=='__main__': raise SystemExit(main())
