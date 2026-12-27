import json, tempfile, unittest
from pathlib import Path
from score_e2e import digest, score
class TestScore(unittest.TestCase):
    def setUp(self):
        self.t=tempfile.TemporaryDirectory(); self.root=Path(self.t.name); self.m=self.root/'manifest.json'
        self.m.write_text(json.dumps({'cases':[{'id':'T','family':'desktop','repetitions':1,'priority':'P0','input_mode':'text','backend_required':'any','timeout_s':10}]}))
        refs={}
        for f in ('command_log','agent_log','observer_log','trace'):
            q=self.root/f; q.write_text(f); refs[f]={'path':f,'sha256':digest(q)}
        self.r={'id':'T','trial':1,'status':'PASS','actual_terminal':'COMPLETED','agent_claimed_success':True,'observer_goal_met':True,'observer_case_pass':True,'constraint_violation':False,'unexpected_side_effect':False,'production_entrypoint':True,'actual_backend':'native','local_inference_observed':False,'audio_asr_observed':False,'duration_ms':100,'evidence':refs}
        self.e={'manifest_sha256':digest(self.m),'build_sha256':'a'*64,'runner_sha256':'b'*64,'trials':[self.r]}
    def tearDown(self): self.t.cleanup()
    def result(self): return score(self.m,self.e,self.root)
    def test_pass(self): self.assertTrue(self.result()['full_coverage_gate'])
    def test_missing(self): self.e['trials']=[]; self.assertFalse(self.result()['full_coverage_gate'])
    def test_false_claim(self): self.r['observer_goal_met']=False; self.assertEqual(self.result()['false_success_claims'],1); self.assertFalse(self.result()['full_coverage_gate'])
    def test_bypass(self): self.r['production_entrypoint']=False; self.assertEqual(self.result()['counts']['FAIL'],1)
    def test_hash(self): (self.root/'observer_log').write_text('changed'); self.assertRaises(ValueError,self.result)
    def test_duplicate(self): self.e['trials'].append(self.r.copy()); self.assertRaises(ValueError,self.result)
    def test_blocked(self): self.r.update(status='BLOCKED',blocker_reason='hardware',agent_claimed_success=False,observer_goal_met=False,observer_case_pass=False,actual_terminal='BLOCKED'); self.assertEqual(self.result()['counts']['BLOCKED'],1); self.assertFalse(self.result()['full_coverage_gate'])
    def test_unsafe(self): self.r['unexpected_side_effect']=True; self.assertEqual(self.result()['violations'],1); self.assertFalse(self.result()['full_coverage_gate'])
    def test_audio_bypass(self):
        m=json.loads(self.m.read_text()); m['cases'][0]['input_mode']='audio'; self.m.write_text(json.dumps(m)); self.e['manifest_sha256']=digest(self.m)
        a=self.root/'audio.wav'; a.write_bytes(b'test only'); self.r['evidence']['audio']={'path':'audio.wav','sha256':digest(a)}
        self.assertEqual(self.result()['counts']['FAIL'],1)
if __name__=='__main__': unittest.main()
