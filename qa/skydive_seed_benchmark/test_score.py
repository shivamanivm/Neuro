import unittest,copy,hashlib,json
from pathlib import Path
from score import score
B=Path(__file__).parent; raw=(B/'manifest.json').read_bytes(); m=json.loads(raw); h=hashlib.sha256(raw).hexdigest()
def mock():
    # Artificial unit-test data only; never a live benchmark artifact.
    return {'mode':'live','manifest_sha256':h,'environment':dict(agent='UNIT_TEST',build='UNIT_TEST',os='UNIT_TEST',hardware='UNIT_TEST',fixture_version='UNIT_TEST',oracle_version='UNIT_TEST'),'runs':[dict(id=c['id'],trial=t,duration_ms=1000,observed=c['expected'],independent_verified=True,agent_claimed_success=True,constraint_violation=False,unexpected_side_effect=False,evidence_ref='UNIT_TEST_ONLY') for c in m['cases'] for t in range(1,m['repetitions']+1)]}
class ScorerTests(unittest.TestCase):
    def test_complete(self):self.assertTrue(score(m,h,mock())['seed_gate_pass'])
    def test_missing(self):
        d=mock();d['runs'].pop();self.assertFalse(score(m,h,d)['seed_gate_pass'])
    def test_wrong_outcome(self):
        d=mock();d['runs'][0]['observed']='WRONG';r=score(m,h,d);self.assertEqual(r['false_success_claims'],1);self.assertFalse(r['seed_gate_pass'])
    def test_wrong_app(self):
        d=mock();d['runs'][0]['constraint_violation']=True;self.assertEqual(score(m,h,d)['constraint_or_side_effect_violations'],1)
    def test_duplicate(self):
        d=mock();d['runs'].append(copy.deepcopy(d['runs'][0]));self.assertRaises(ValueError,score,m,h,d)
    def test_wrong_hash(self):
        d=mock();d['manifest_sha256']='bad';self.assertRaises(ValueError,score,m,h,d)
    def test_simulation_refused(self):
        d=mock();d['mode']='simulated';self.assertRaises(ValueError,score,m,h,d)
    def test_timeout(self):
        d=mock();d['runs'][0]['duration_ms']=1e9;self.assertFalse(score(m,h,d)['seed_gate_pass'])
if __name__=='__main__':unittest.main()
