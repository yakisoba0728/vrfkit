import copy
import hashlib
import json
from pathlib import Path
import struct
import os
import subprocess
import sys
import tempfile
import unittest

import pyarrow as pa
import pyarrow.parquet as pq
from support import TempDirTestCase, read_parquet, run_cli
import extract_kill_ledger as tool
from test_extract_kill_observations import SCHEMA, array, row as field_row
from wire_fixtures import write_empty_tables

from extract_kill_ledger import (
    ActorIdentityIndex, DEATH_NAME, InputError, match_deaths, validate_death_payload,
)

CHARACTER = '/Game/Characters/Test/Test_PC.Test_PC_C'


def actor(time=10, packet=1, event='open', guid=100, group=CHARACTER):
    return {'time_ms':time, 'packet_id':packet, 'event':event, 'actor_net_guid':guid, 'class_path':group}


def prop(time=10, packet=1, value=20, **kwargs):
    row = {'time_ms':time, 'packet_id':packet, 'actor_net_guid':100,
           'object_net_guid':None, 'group_path':CHARACTER, 'field_name':'PlayerState',
           'value_i64':value, 'value_f64':None, 'value_bool':None, 'value_str':None,
           'raw_bits':bytes([value*2]) if type(value) is int and value < 128 else b'\x00', 'bit_count':8}
    return dict(row, **kwargs)


class IdentityTests(unittest.TestCase):
    def test_prior_identity_dormancy_and_closed_actor(self):
        index = ActorIdentityIndex([actor(), actor(30,3,'dormant'), actor(50,5,'close')], [(42,prop())])
        value = index.resolve(100,40)
        self.assertEqual((value['status'],value['player_state_ref'],value['mapping_field_rows']),('resolved',20,[42]))
        self.assertEqual(index.resolve(100,50)['status'],'event_time_lifecycle_boundary')
        self.assertEqual(index.resolve(100,51)['status'],'actor_closed')

    def test_reopen_does_not_inherit_prior_player_state(self):
        index = ActorIdentityIndex([actor(),actor(20,2,'close'),actor(30,3)],[(0,prop())])
        self.assertEqual(index.resolve(100,40)['status'],'no_prior_player_state')

    def test_a_wake_from_dormancy_keeps_the_lifetime(self):
        rows = [actor(), actor(20, 2, 'dormant'), actor(30, 3)]
        index = ActorIdentityIndex(rows, [(7, prop(15, 2))])
        value = index.resolve(100, 40)
        self.assertEqual((value['status'], value['player_state_ref'], value['actor_open_row']), ('resolved', 20, 0))
        self.assertEqual(index.resolve(100, 30)['status'], 'resolved')
        self.assertEqual(index.wakes, 1)

    def test_a_second_open_without_dormancy_is_still_a_new_lifetime(self):
        index = ActorIdentityIndex([actor(), actor(30, 3)], [(7, prop(15, 2))])
        self.assertEqual(index.resolve(100, 40)['status'], 'no_prior_player_state')
        self.assertEqual(index.wakes, 0)

    def test_a_wake_as_another_class_is_a_conflict(self):
        rows = [actor(), actor(20, 2, 'dormant'), actor(30, 3, group='/Game/Characters/Other')]
        index = ActorIdentityIndex(rows, [(7, prop(15, 2))])
        self.assertEqual(index.resolve(100, 25)['status'], 'resolved')
        self.assertEqual(index.resolve(100, 40)['status'], 'ambiguous_actor_lifecycle')
        closed = ActorIdentityIndex([*rows, actor(50, 5, 'close'), actor(60, 6)], [(7, prop(70, 7))])
        self.assertEqual(closed.resolve(100, 80)['status'], 'resolved')

    def test_unknown_and_conflicting_latest_values_clear_identity(self):
        for extra,expected in [([(1,prop(20,2,None))],'untyped_player_state'),
                               ([(1,prop(20,2,20)),(2,prop(20,2,21))],'ambiguous_player_state')]:
            index=ActorIdentityIndex([actor()],[(0,prop()),*extra])
            self.assertEqual(index.resolve(100,30)['status'],expected)

    def test_equal_event_time_mapping_is_not_given_packet_order(self):
        index=ActorIdentityIndex([actor()],[(0,prop()),(1,prop(30,3,21))])
        self.assertEqual(index.resolve(100,30)['status'],'event_time_mapping_boundary')
        self.assertEqual(index.resolve(100,31)['player_state_ref'],21)

    def test_nested_foreign_group_and_future_mappings_do_not_resolve(self):
        for row in [prop(object_net_guid=500),prop(group_path='/Game/Other'),prop(time=40,packet=4)]:
            index=ActorIdentityIndex([actor()],[(0,row)])
            self.assertEqual(index.resolve(100,30)['status'],'no_prior_player_state')

    def test_raw_reference_and_python_bool_cannot_masquerade_as_id(self):
        for row in [prop(value=20,raw_bits=b'\x2a'),prop(value=True),prop(value=20,value_bool=True)]:
            with self.assertRaises(InputError):
                ActorIdentityIndex([actor()],[(0,row)]).resolve(100,30)

    def test_lifecycle_ambiguity_and_regression_are_visible(self):
        index=ActorIdentityIndex([actor(),actor(group='/Game/Characters/Other')],[(0,prop())])
        self.assertEqual(index.resolve(100,30)['status'],'ambiguous_actor_lifecycle')
        index=ActorIdentityIndex([actor(),actor(5,2)],[(0,prop())])
        self.assertEqual(index.resolve(100,30)['status'],'lifecycle_time_regression')

    def test_both_clocks_must_advance_across_lifetime_and_mapping_history(self):
        rows = [actor(10, 4), actor(20, 2, "dormant")]
        index = ActorIdentityIndex(rows, [(0, prop(11, 5))])
        self.assertEqual(index.resolve(100, 30)["status"], "lifecycle_time_regression")
        for newer in (prop(15, 1), prop(None, 4), prop(20, None), prop(5, 3)):
            with self.subTest(newer=newer):
                index = ActorIdentityIndex([actor()], [(0, prop(12, 2)), (1, newer)])
                self.assertEqual(index.resolve(100, 30)["status"], "ambiguous_player_state")
        index = ActorIdentityIndex([actor(10, 3)], [(0, prop(11, 2))])
        self.assertNotEqual(index.resolve(100, 30)["status"], "resolved")

    def test_mapping_rejects_equal_numeric_foreign_types_and_different_channels(self):
        for rows, write in (([actor(guid=100.)], prop()), ([actor()], prop(actor_net_guid=100.)),
                            ([actor()], prop(packet=1.)), ([actor()], prop(time=10.))):
            with self.subTest(rows=rows, write=write), self.assertRaises(InputError):
                ActorIdentityIndex(rows, [(0, write)]).resolve(100, 20)
        lifecycle = [actor() | {"channel_index": 3}, actor(20, 2, "dormant") | {"channel_index": 3},
                     actor(30, 3) | {"channel_index": 4}]
        valid = prop(12, 1, channel_index=3)
        for channel, status in ((3, "ambiguous_player_state"), (4, "resolved")):
            index = ActorIdentityIndex(lifecycle, [(0, valid), (1, prop(31, 4, 22, channel_index=channel))])
            self.assertEqual(index.resolve(100, 40)["status"], status)
            self.assertEqual(index.resolve(100, 25)["player_state_ref"], 20)

    def test_nullable_and_missing_raw_evidence_is_structured(self):
        for row in (prop(bit_count=None), prop(bit_count='8'),
                    prop(raw_bits=None), prop(raw_bits='ab')):
            with self.subTest(row=row), self.assertRaisesRegex(
                    InputError, "typed value disagrees with raw reference"):
                ActorIdentityIndex([actor()], [(0, row)]).resolve(100, 30)
        for key in ('bit_count', 'raw_bits'):
            row = prop()
            del row[key]
            with self.subTest(key=key), self.assertRaisesRegex(
                    InputError, "typed value disagrees with raw reference"):
                ActorIdentityIndex([actor()], [(0, row)]).resolve(100, 30)

    def test_nullable_lifecycle_and_mapping_coordinates_do_not_break_ordering(self):
        index = ActorIdentityIndex([actor(time=None)], [(0, prop())])
        self.assertEqual(index.resolve(100, 40)['status'], 'lifecycle_time_regression')
        index = ActorIdentityIndex([actor(packet=None)], [(0, prop())])
        self.assertEqual(index.resolve(100, 40)['status'], 'lifecycle_time_regression')
        index = ActorIdentityIndex([actor()], [(0, prop(time=None))])
        self.assertEqual(index.resolve(100, 40)['status'], 'no_prior_player_state')
        index = ActorIdentityIndex([actor()], [(0, prop(packet=None))])
        self.assertEqual(index.resolve(100, 40)['status'], 'no_prior_player_state')


class JoinTests(unittest.TestCase):
    @staticmethod
    def death(time=100):
        return {'time1':time,'payload_issue':None,
                'round_identity':{'status':'resolved','round_number':3},
                'killer_identity':{'status':'resolved','player_state_ref':20},
                'victim_identity':{'status':'resolved','player_state_ref':21}}

    @staticmethod
    def observation(time=109):
        return {'time_ms':time,'actor_net_guid':20,'members':{'victim_ref':21,'round_number':3}}

    def test_identity_is_required_in_addition_to_window(self):
        d=self.death();k=self.observation()
        self.assertEqual(match_deaths([d],[k])[0],[(0,0)])
        k['members']['victim_ref']=22
        self.assertEqual(match_deaths([d],[k])[0],[])

    def test_victim_time_view_does_not_use_instigator_to_resolve_ties(self):
        missing, known = self.death(), self.death(105)
        missing["killer_identity"] = {"status": "null_reference", "player_state_ref": None}
        call = self.observation()
        self.assertEqual(match_deaths([missing], [call])[0], [])
        self.assertEqual(match_deaths([missing], [call], require_instigator=False)[0], [(0, 0)])
        self.assertEqual(match_deaths([missing, known], [call])[0], [(0, 1)])
        self.assertEqual(match_deaths([missing, known], [call], require_instigator=False)[0], [])
        missing["victim_identity"]["status"] = "ambiguous"
        self.assertEqual(match_deaths([missing], [call], require_instigator=False)[0], [])

    def test_both_sides_must_be_unique_without_greedy_consumption(self):
        self.assertEqual(match_deaths([self.death()],[self.observation(),self.observation()])[0],[])
        self.assertEqual(match_deaths([self.death(),self.death(105)],[self.observation()])[0],[])
        # Greedy order could force k1 after consuming e0 for k0; this refuses it.
        self.assertEqual(match_deaths([self.death(100),self.death(130)],
                                     [self.observation(109),self.observation(139)])[0],[])

    def test_time_direction_boundary_and_unvalidated_events(self):
        for time in (99,151):
            self.assertEqual(match_deaths([self.death()],[self.observation(time)])[0],[])
        for time in (100,150):
            self.assertEqual(match_deaths([self.death()],[self.observation(time)])[0],[(0,0)])
        d=self.death();d['payload_issue']='payload_tag'
        self.assertEqual(match_deaths([d],[self.observation()])[0],[])

    def test_cross_round_and_unresolved_round_are_not_joined(self):
        d=self.death(); d['round_identity']['round_number']=2
        self.assertEqual(match_deaths([d],[self.observation()])[0],[])
        d['round_identity'].update(status='ambiguous_round',round_number=3)
        self.assertEqual(match_deaths([d],[self.observation()])[0],[])

    def test_round_boundaries_and_invalid_latest_do_not_fall_back(self):
        first={'time1':10,'word0':3,'payload_issue':None,'event_row_ordinal':8}
        self.assertEqual(tool.resolve_round([first],11)['round_number'],3)
        self.assertEqual(tool.resolve_round([first],10)['status'],'event_time_round_boundary')
        self.assertEqual(tool.resolve_round([first],9)['status'],'no_prior_round')
        self.assertEqual(tool.resolve_round([first,first],11)['status'],'ambiguous_round')
        later=dict(first,time1=20,payload_issue='payload_tag')
        self.assertEqual(tool.resolve_round([first,later],21)['status'],'unvalidated_round')


    def test_an_observation_without_a_time_cannot_match(self):
        observation = self.observation()
        observation['time_ms'] = None
        self.assertEqual(match_deaths([self.death()], [observation])[0], [])


class PayloadTests(unittest.TestCase):
    @staticmethod
    def event(wide=False):
        text=DEATH_NAME.encode('utf-16-le' if wide else 'utf-8')+(b'\0\0' if wide else b'\0')
        length=-(len(DEATH_NAME)+1) if wide else len(text)
        raw=struct.pack('<IIIi',8,100,200,length)+text+struct.pack('<f',0.5)
        return dict(raw_payload=raw,payload_size=len(raw),word0=100,word1=200,
                    payload_tag=8,payload_name=DEATH_NAME,payload_seconds=0.5,time1=500)

    def test_all_event_identities_match_the_rust_pinned_adapter_contract(self):
        import to_valplay_bundle as adapter

        for index, expected in enumerate((adapter._SERVER_TIMELINE_WORD_COUNTS,
                                          adapter._SERVER_TIMELINE_PAYLOAD_TAGS,
                                          adapter._SERVER_TIMELINE_PAYLOAD_NAMES)):
            self.assertEqual({key: spec[index] for key, spec in tool.EVENT_LAYOUTS.items()}, expected)
        for group, (_, tag, name) in tool.EVENT_LAYOUTS.items():
            for row in (dict(group=group), dict(payload_name=name), dict(payload_tag=tag)):
                with self.subTest(group=group, row=row):
                    self.assertEqual(tool.event_candidate(row, *tool.EVENT_LAYOUTS), group)
                    self.assertIsNone(tool.event_candidate(row, *(tool.EVENT_LAYOUTS.keys() - {group})))
            self.assertIsNone(tool.event_candidate(dict(payload_tag=float(tag)), group))

    def test_complete_narrow_and_wide_payload(self):
        self.assertIsNone(validate_death_payload(self.event()))
        self.assertIsNone(validate_death_payload(self.event(True)))

    def test_instant_event_clocks_agree_when_the_end_column_is_present(self):
        self.assertIsNone(validate_death_payload(dict(self.event(), time2=500)))
        for end in (499, 501, 500., False, None):
            with self.subTest(end=end):
                self.assertEqual(validate_death_payload(dict(self.event(), time2=end)), "payload_time")

    def test_size_and_time_are_exact_export_integers(self):
        row = self.event()
        # A matching float clock can still fall outside the event's u32 range.
        seconds = float(1 << 23)
        raw = row['raw_payload'][:-4] + struct.pack('<f', seconds)
        for change, issue in [({'payload_size': float(row['payload_size'])}, 'payload_size'),
                              (dict(raw_payload=raw, payload_seconds=seconds, time1=int(seconds * 1000)), 'payload_time')]:
            with self.subTest(issue=issue):
                self.assertEqual(validate_death_payload(row | change), issue)

    def test_malformed_or_inconsistent_payload_is_visible(self):
        for key,value in [('word0',101),('word1',None),('payload_tag',9),('payload_seconds',0.6),
                          ('payload_seconds',0.5+1e-10),('payload_seconds',True),
                          ('payload_name','wrong'),('time1',510),('payload_size',1)]:
            row=copy.deepcopy(self.event());row[key]=value
            self.assertIsNotNone(validate_death_payload(row),key)
        for raw in [self.event()['raw_payload'][:-1],self.event()['raw_payload']+b'\0']:
            row=self.event();row.update(raw_payload=raw,payload_size=len(raw))
            self.assertIsNotNone(validate_death_payload(row))


def make_export(root, build='++Ares-Core+release-13.05'):
    """Small real Parquet export with two pawn-to-PlayerState bridges and a kill."""
    root.mkdir()
    producer=tool.observation_extractor
    declarations={0:producer.PARENT,**producer.DECL}
    manifest={'replay_build':build,
              'net_field_export_groups':[{'path':producer.GROUP,'fields':[
                  {'handle':h,'name':v[0],'compatible_checksum':v[1]} for h,v in declarations.items()]}]}
    (root/'manifest.json').write_text(json.dumps(manifest),encoding='utf-8')
    leaves=[(3,8,b'\x2a','value_i64',21),(4,8,b'\0','value_i64',0),
            (5,33,b'\1\0\0\0\0','value_str',''),(9,8,b'\0','value_i64',0),
            (10,32,struct.pack('<f',10.0),'value_f64',10.0),
            (11,8,b'\2','value_i64',2),(12,32,struct.pack('<f',0.5),'value_f64',0.5),
            (13,32,struct.pack('<f',0.1),'value_f64',float(struct.unpack('<f',struct.pack('<f',0.1))[0])),
            (14,32,struct.pack('<i',3),'value_i64',3),(15,1,b'\0','value_bool',False)]
    rows=[field_row(**prop()),field_row(**prop(value=21,actor_net_guid=200))]
    for handle,width,raw,column,value in leaves:
        item=field_row(time_ms=509,actor_net_guid=20,handle=handle,
                       field_name='KillData[0].'+producer.DECL[handle][0],
                       raw_bits=raw,bit_count=width,value_bool=None)
        item[column]=value
        rows.append(item)
    raw,width=array([(0,[(h,w,r) for h,w,r,_,_ in leaves])])
    rows.append(field_row(time_ms=509,actor_net_guid=20,handle=0,field_name='KillData',
                          compatible_checksum=producer.PARENT[1],raw_bits=raw,bit_count=width,value_bool=None))
    pq.write_table(pa.Table.from_pylist(rows,schema=SCHEMA),root/'fields.parquet')
    write_empty_tables(root)
    pq.write_table(pa.Table.from_pylist([actor(),actor(guid=200),actor(guid=20),actor(guid=21)]),root/'actors.parquet')
    name='EReplayEventGroup::RoundStart'; text=name.encode()+b'\0'
    raw=struct.pack('<IIi',2,3,len(text))+text+struct.pack('<f',0.125)
    start=dict(PayloadTests.event(),raw_payload=raw,payload_size=len(raw),word0=3,word1=None,
               payload_tag=2,payload_name=name,payload_seconds=0.125,time1=125,
               group='roundStarted',id='round-3',metadata='3',time2=125)
    death=dict(PayloadTests.event(),group='characterDeath',id='death-1',metadata='',time2=500)
    pq.write_table(pa.Table.from_pylist([start,death]),root/'events.parquet')
    return root


class IntegrationTests(TempDirTestCase):
    def test_real_cli_retains_physical_sources(self):
        root=self.tmp(); export=make_export(root/'export'); out=root/'ledger.json'
        command=[sys.executable,'-W','error',str(Path(tool.__file__)),
                 '--export',str(export),'--out',str(out)]
        run=subprocess.run(command,capture_output=True,text=True,encoding='utf-8',errors='strict',env=dict(os.environ,PYTHONIOENCODING='utf-8'))
        self.assertEqual(run.returncode,0,run.stderr)
        result=json.loads(out.read_text(encoding='utf-8'))
        self.assertEqual(result['counts']['matched_pairs'],1)
        self.assertEqual(result['death_events'][0]['event_row_ordinal'],1)
        self.assertEqual(result['death_events'][0]['killer_identity']['mapping_field_rows'],[0])
        self.assertEqual(result['death_events'][0]['victim_identity']['mapping_field_rows'],[1])
        self.assertEqual(result['death_events'][0]['round_identity']['round_event_row_ordinal'],0)
        self.assertEqual(result['state_projection']['entities'][0]['base']['source']['physical_parent_row_ordinal'],12)

    def test_duplicate_manifest_replay_build_is_refused_when_last_is_valid(self):
        root = self.tmp()
        export = make_export(root / 'export')
        path = export / 'manifest.json'
        original = path.read_bytes()
        path.write_bytes(b'{"replay_build": "wrong", ' + original.lstrip()[1:])
        out = root / 'ledger.json'
        code, _, stderr = run_cli(tool.main, '--export', export, '--out', out)
        self.assertEqual(code, 1, stderr)
        self.assertIn('duplicate', stderr.lower())
        self.assertFalse(out.exists())

    def test_malformed_declaration_inherits_controlled_failure(self):
        cases = (
            ("group", lambda m: m.update(net_field_export_groups=[1])),
            ("float handle", lambda m: m["net_field_export_groups"][0]["fields"][1].update(handle=3.0)),
            ("float checksum", lambda m: m["net_field_export_groups"][0]["fields"][1].update(
                compatible_checksum=float(tool.observation_extractor.DECL[3][1]))),
            ("bool extra handle", lambda m: m["net_field_export_groups"][0]["fields"].append(
                {"handle": True, "name": "Extra", "compatible_checksum": 7})),
        )
        for label, mutate in cases:
            with self.subTest(label=label):
                root = self.tmp()
                export = make_export(root / 'export')
                path = export / 'manifest.json'
                manifest = json.loads(path.read_text(encoding='utf-8'))
                mutate(manifest)
                path.write_text(json.dumps(manifest), encoding='utf-8')
                out = root / 'ledger.json'
                self.assert_export_refused(tool.main, export, out)

    def test_original_manifest_bytes_are_hashed_in_both_reports(self):
        export = make_export(self.tmp() / 'export')
        path = export / 'manifest.json'
        raw = b'\n  ' + path.read_bytes() + b'\n\n'
        path.write_bytes(raw)
        expected = hashlib.sha256(raw).hexdigest()
        got = tool.extract(export)
        self.assertEqual(got['provenance']['manifest_sha256'], expected)
        self.assertEqual(got['source_observations']['provenance']['manifest_sha256'], expected)

    def test_measured_13_06_export_is_joined(self):
        t = self.tmp()
        export=make_export(t/'export',build='++Ares-Core+release-13.06')
        got=tool.extract(export)
        self.assertEqual(got['provenance']['replay_build'],'++Ares-Core+release-13.06')
        self.assertEqual(got['counts']['matched_pairs'],1)
        self.assertEqual(got['counts']['state']['entities'],1)

    def test_unmeasured_build_fails_through_the_cli_without_writing(self):
        root=self.tmp(); export=make_export(root/'export',build='++Ares-Core+release-13.07')
        out=root/'ledger.json'
        run=subprocess.run([sys.executable,'-W','error',str(Path(tool.__file__)),
                            '--export',str(export),'--out',str(out)],
                           capture_output=True,text=True,encoding='utf-8',errors='strict',env=dict(os.environ,PYTHONIOENCODING='utf-8'))
        self.assertEqual(run.returncode,1,run.stderr)
        self.assertIn('outside the measured KillData set',run.stderr)
        self.assertFalse(out.exists())

    def test_payload_labels_preserve_damaged_event_group_rows(self):
        for i, stream in enumerate(("round_start_events", "death_events")):
            export = make_export(self.tmp() / "replay")
            path = export / "events.parquet"
            table = read_parquet(path)
            rows = table.to_pylist()
            rows[i]["group"] = "unrelated"
            pq.write_table(pa.Table.from_pylist(rows, schema=table.schema), path)
            result = tool.extract(export)
            with self.subTest(stream=stream):
                self.assertEqual(result["counts"]["matched_pairs"], 0)
                self.assertEqual(len(result[stream]), 1)
                self.assertEqual(result[stream][0]["event_row_ordinal"], i)
                self.assertEqual(result[stream][0]["payload_issue"], "payload_group")
                self.assertEqual(result[stream][0]["raw_payload_hex"], rows[i]["raw_payload"].hex())

    def test_tag_only_witnesses_cannot_disappear_from_the_ledger(self):
        export = make_export(self.tmp() / "export")
        path = export / "events.parquet"
        table = read_parquet(path)
        rows = [dict(row, group="other", payload_name=None) for row in table.to_pylist()]
        pq.write_table(pa.Table.from_pylist(rows, schema=table.schema), path)
        result = tool.extract(export)
        self.assertEqual(result["counts"]["matched_pairs"], 0)
        for ordinal, key in enumerate(("round_start_events", "death_events")):
            with self.subTest(key=key):
                self.assertEqual([(r["event_row_ordinal"], r["payload_issue"]) for r in result[key]],
                                 [(ordinal, "payload_group")])

    def test_missing_raw_event_is_retained_unjoined(self):
        t = self.tmp()
        export=make_export(t/'export'); path=export/'events.parquet'
        table=read_parquet(path); rows=table.to_pylist(); rows[1]['raw_payload']=None
        pq.write_table(pa.Table.from_pylist(rows,schema=table.schema),path)
        got=tool.extract(export)
        self.assertEqual(got['counts']['matched_pairs'],0)
        self.assertEqual(got['death_events'][0]['payload_issue'],'payload_size')
        self.assertIsNone(got['death_events'][0]['raw_payload_hex'])
        self.assertEqual(len(got['unmatched_main_observations']),1)

    def test_nonbinary_event_payload_is_controlled(self):
        for index, group in ((0, 'roundStarted'), (1, 'characterDeath')):
            for raw in ('x', 1):
                with self.subTest(group=group, raw=raw):
                    root = self.tmp()
                    export = make_export(root / 'export')
                    path = export / 'events.parquet'
                    event = read_parquet(path).slice(index, 1)
                    self.assertEqual(event['group'][0].as_py(), group)
                    at = event.column_names.index('raw_payload')
                    pq.write_table(event.set_column(at, 'raw_payload', pa.array([raw])), path)
                    with self.assertRaises(InputError):
                        tool.extract(export)
                    self.assert_export_refused(tool.main, export, root / 'ledger.json')

    def test_nullable_event_and_round_times_are_retained_unresolved(self):
        for event_index,issue,round_status in ((1,'payload_time','invalid_event_time'),
                                                (0,None,'unorderable_round')):
            with self.subTest(event_index=event_index), tempfile.TemporaryDirectory() as t:
                export=make_export(Path(t)/'export'); path=export/'events.parquet'
                table=read_parquet(path); rows=table.to_pylist(); rows[event_index]['time1']=None
                pq.write_table(pa.Table.from_pylist(rows,schema=table.schema),path)
                got=tool.extract(export)
                self.assertEqual(got['counts']['matched_pairs'],0)
                self.assertEqual(got['death_events'][0]['payload_issue'],issue)
                self.assertEqual(got['death_events'][0]['round_identity']['status'],round_status)
                self.assertEqual(got['death_events'][0]['raw_payload_hex'],rows[1]['raw_payload'].hex())

    def test_different_killer_context_remains_unjoined(self):
        t = self.tmp()
        export=make_export(t/'export'); path=export/'fields.parquet'
        table=read_parquet(path); rows=table.to_pylist()
        rows[0].update(value_i64=21,raw_bits=b'\x2a')
        pq.write_table(pa.Table.from_pylist(rows,schema=table.schema),path)
        got=tool.extract(export)
        self.assertEqual(got['counts']['matched_pairs'],0)
        self.assertEqual(got['counts']['unmatched_with_different_killer_context'],1)
        self.assertEqual(got["counts"]["victim_time_pairs"], 1)
        self.assertEqual(got["counts"]["victim_time_instigator_disagreements"], 1)
        self.assertEqual(got["death_events"][0]["killdata_join"]["status"], "no_candidate")
        witness = got["death_events"][0]["victim_time_join"]
        self.assertEqual((witness["status"], witness["replication_lag_ms"]), ("matched", 9))
        self.assertFalse(witness["instigator_matches_owner"])
        context=got['unmatched_main_observations'][0]['different_killer_same_victim_context']
        self.assertEqual(context,[{'event_row_ordinal':1,'event_killer_player_state_ref':21,'replication_lag_ms':9}])

    def test_an_observation_without_a_time_is_retained_unmatched(self):
        root = self.tmp(); export = make_export(root / 'export'); path = export / 'fields.parquet'
        table = read_parquet(path); rows = table.to_pylist()
        for row in rows:
            if (row['field_name'] or '').startswith('KillData'):
                row['time_ms'] = None
        pq.write_table(pa.Table.from_pylist(rows, schema=table.schema), path)
        got = tool.extract(export)
        self.assertEqual(got['counts']['matched_pairs'], 0)
        self.assertEqual(got['unmatched_main_observations'][0]['status'], 'no_candidate')
        self.assertEqual(got['unmatched_main_observations'][0]['different_killer_same_victim_context'], [])

    def test_non_finite_payload_seconds_is_retained_as_absence_and_json_writes(self):
        root = self.tmp(); export = make_export(root / 'export'); path = export / 'events.parquet'
        table = read_parquet(path); rows = table.to_pylist()
        for row in rows:
            row['payload_seconds'] = float('nan')
        pq.write_table(pa.Table.from_pylist(rows, schema=table.schema), path)
        out = root / 'ledger.json'
        code, stdout, stderr = run_cli(tool.main, '--export', export, '--out', out)
        self.assertEqual(code, 0, stderr)
        result = json.loads(out.read_text(encoding='utf-8'))
        self.assertIsNone(result['death_events'][0]['payload_seconds'])
        self.assertEqual(result['death_events'][0]['payload_issue'], 'payload_seconds_column')
        self.assertIsNone(result['round_start_events'][0]['payload_seconds'])
        self.assertEqual(result['round_start_events'][0]['payload_issue'], 'payload_seconds_column')

    def test_cli_prints_every_counter_with_its_zero(self):
        root = self.tmp(); export = make_export(root / 'export'); out = root / 'ledger.json'
        code, stdout, stderr = run_cli(tool.main, '--export', export, '--out', out)
        self.assertEqual(code, 0, stderr)
        result = json.loads(out.read_text(encoding='utf-8'))
        for key, value in result['counts'].items():
            if isinstance(value, dict):
                for subkey in value:
                    self.assertIn(f"  {key}.{subkey}: ", stdout)
            else:
                self.assertIn(f"  {key}: ", stdout)

    def test_cli_refuses_source_aliases_without_writing(self):
        root=self.tmp(); export=make_export(root/'export')
        for output in (export/'events.parquet',Path(tool.__file__),Path(tool.__file__).with_name('kill_state.py')):
            before=output.read_bytes()
            run=subprocess.run([sys.executable,'-W','error',str(Path(tool.__file__)),
                                '--export',str(export),'--out',str(output)],
                               capture_output=True,text=True,encoding='utf-8',errors='strict',env=dict(os.environ,PYTHONIOENCODING='utf-8'))
            self.assertEqual(run.returncode,1,run.stderr)
            self.assertIn('FAILED:',run.stderr)
            self.assertEqual(output.read_bytes(),before)
