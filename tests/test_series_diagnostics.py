"""Fictional unrelated series exercise general metadata reconciliation."""
from unittest.mock import patch
import unittest
from storiesonhand_core.series_identity import reconcile_series
from storiesonhand_web.collections import Collections
from storiesonhand_web.catalog import CatalogUnavailable


def work(identity,title,author='Rowan Example'):
    return {'id':identity,'title':title,'contributions':[{'author':{'name':author}}],
            'editions':[{'title':title,'language':{'code2':'en'}}]}


class Catalog:
    def cached(self,key,operation,**kwargs):return operation()


class SeriesDiagnosticsTests(unittest.TestCase):
    def plan(self,entries,total,corroboration=None,pages=None):
        origin={'kind':'book','provider':'hardcover','providerId':'1','ref':'hardcover:book:1','title':'Fictional First','authors':['Rowan Example']}
        option={'ref':'hardcover:series:123','type':'book_series','title':'Fictional Journeys','rootProviderId':'1'}
        resolver=Collections({},Catalog())
        def fetch(query,variables):
            if pages is not None:return pages[variables['offset']//25]
            return {'series':[{'id':123,'primary_books_count':total,'book_series':entries[variables['offset']:variables['offset']+25]}]}
        with patch.object(resolver,'options',return_value=[option]),patch.object(resolver,'hardcover',side_effect=fetch),patch.object(resolver,'corroborate',return_value=corroboration):
            return resolver.resolve(origin,option['ref'])

    def test_unknown_total_exposes_only_observed_interior_gaps(self):
        plan=self.plan([{'position':1,'book':work(1,'Fictional First')},{'position':3,'book':work(3,'Fictional Third')}],None)
        self.assertFalse(plan['complete']);self.assertIsNone(plan['expectedCount']);self.assertEqual(plan['missingPositions'],[2])
        self.assertEqual(plan['unresolvedVolumes'],[{'position':2,'state':'missing'}])
        self.assertIn('unknown-total',[d['code'] for d in plan['diagnostics']]);self.assertFalse(plan['sourceEvidence']['totalVerified'])

    def test_independent_title_and_author_evidence_can_repair_a_missing_position(self):
        entries=[{'position':1,'book':work(1,'Fictional First')},{'position':None,'book':work(2,'Fictional Second')}]
        confirmation={'source':'https://metadata.example.invalid/fictional','slots':{1:{'titles':['Fictional First'],'authors':['Rowan Example']},2:{'titles':['Fictional Second'],'authors':['Rowan Example']}}}
        plan=self.plan(entries,2,confirmation)
        self.assertTrue(plan['complete']);self.assertEqual([m['seriesPosition'] for m in plan['members']],[1,2])
        self.assertEqual(plan['reconciliation']['correctedPositions'],1)
        self.assertIn('corroborated-positions',[d['code'] for d in plan['diagnostics']])

    def test_position_repairs_require_unique_matching_authorship(self):
        entries=[{'position':1,'book':work(1,'Fictional First')},{'position':None,'book':work(2,'Fictional Second')}]
        for slots in ({2:{'titles':['Fictional Second'],'authors':['Someone Else']}},
                      {2:{'titles':['Fictional Second'],'authors':['Rowan Example']},3:{'titles':['Fictional Second'],'authors':['Rowan Example']}}):
            result=reconcile_series(entries,{},2,confirmation=slots)
            self.assertFalse(result['countMatches']);self.assertEqual(result['missing'],[2]);self.assertEqual(result['unpositionedCount'],1)

    def test_unnumbered_edition_with_strong_identity_merges_into_one_existing_slot(self):
        first=work(1,'Fictional First');edition=work(2,'Fictional First');edition['canonical_id']=1
        result=reconcile_series([{'position':1,'book':first},{'position':None,'book':edition}],{},1)
        self.assertTrue(result['countMatches']);self.assertEqual(result['mergedEditions'],1);self.assertEqual(result['unpositionedCount'],0)

    def test_unnumbered_companion_is_diagnosed_without_inventing_a_number(self):
        plan=self.plan([{'position':1,'book':work(1,'Fictional First')},{'position':None,'book':work(2,'A Companion Atlas')}],1)
        self.assertTrue(plan['complete']);self.assertEqual(len(plan['members']),1)
        self.assertEqual(plan['reconciliation']['unpositionedCount'],1)
        self.assertIn('unpositioned-works',[d['code'] for d in plan['diagnostics']])

    def test_placeholders_conflicts_and_positions_beyond_total_are_distinct(self):
        entries=[{'position':1,'book':work(1,'Fictional First')},{'position':2,'book':work(2,'Untitled Fictional Series #2')},
                 {'position':3,'book':work(3,'Fictional Third')},{'position':3,'book':work(4,'Different Third')},
                 {'position':5,'book':work(5,'Fictional Fifth')}]
        plan=self.plan(entries,4)
        self.assertFalse(plan['complete']);self.assertEqual(plan['missingPositions'],[2,3,4])
        self.assertEqual(plan['conflictingPositions'],[3]);self.assertEqual(plan['reconciliation']['unexpectedPositions'],[5])
        states={v['position']:v['state'] for v in plan['unresolvedVolumes']}
        self.assertEqual(states,{2:'placeholder',3:'conflicting',4:'missing'})

    def test_repeated_pages_and_changing_totals_never_claim_complete(self):
        entries=[{'position':i,'book':work(i,'Fictional First' if i==1 else 'Fictional Volume '+str(i))} for i in range(1,26)]
        page={'series':[{'id':123,'primary_books_count':25,'book_series':entries}]}
        plan=self.plan([],25,pages=[page,page])
        self.assertFalse(plan['complete']);self.assertFalse(plan['sourceEvidence']['paginationComplete'])
        self.assertIn('pagination-repeated',[d['code'] for d in plan['diagnostics']])
        second={'series':[{'id':123,'primary_books_count':26,'book_series':[]}]}
        plan=self.plan([],25,pages=[page,second])
        self.assertFalse(plan['complete']);self.assertEqual(plan['sourceEvidence']['declaredCounts'],[25,26])
        self.assertIn('conflicting-totals',[d['code'] for d in plan['diagnostics']])

    def test_boolean_positions_are_not_main_volume_one(self):
        result=reconcile_series([{'position':True,'book':work(1,'Fictional First')}],{},1)
        self.assertFalse(result['countMatches']);self.assertEqual(result['missing'],[1])

    def test_crowded_source_slot_is_bounded_and_left_ambiguous(self):
        entries=[{'position':1,'book':work(i,'Competing Fictional Work '+str(i))} for i in range(1,66)]
        plan=self.plan(entries,1)
        self.assertFalse(plan['complete']);self.assertEqual(plan['conflictingPositions'],[1])
        self.assertEqual(plan['reconciliation']['limitedPositions'],[1])
        self.assertIn('ambiguous-candidate-limit',[d['code'] for d in plan['diagnostics']])

    def test_plain_and_numbered_upcoming_placeholders_do_not_become_downloads(self):
        for title in ('Untitled','TBA','Fictional Series Book 2 (Untitled)'):
            entries=[{'position':1,'book':work(1,'Fictional First')},{'position':2,'book':work(2,title)}]
            plan=self.plan(entries,2)
            self.assertFalse(plan['complete']);self.assertEqual(plan['missingPositions'],[2]);self.assertEqual(len(plan['members']),1)

    def test_declared_alternate_titles_survive_merging_an_edition(self):
        first=work(1,'Fictional First');first['alternative_titles']=['First in Another Language']
        result=reconcile_series([{'position':1,'book':first}],{},1)
        self.assertIn('First in Another Language',result['selected'][0][1]['alternative_titles'])

    def test_aggregate_source_metadata_stops_before_unbounded_collection_growth(self):
        entries=[]
        for number in range(1,101):
            row=work(number,'Fictional First' if number==1 else 'Fictional Volume '+str(number));row['description']='x'*200000
            entries.append({'position':number,'book':row})
        with self.assertRaises(CatalogUnavailable):self.plan(entries,100)
