import sqlite3
import unittest

from storiesonhand_core.acquisition import Jobs


class ReleaseDecisions(unittest.TestCase):
    def test_automatic_choice_alternatives_override_and_blocked_have_distinct_outcomes(self):
        with sqlite3.connect(':memory:') as db:
            db.row_factory=sqlite3.Row
            jobs=Jobs(db)
            def add(title,protocol,score,rank=1,reasons=(),selectable=True):
                return jobs.record_release(1,{'title':title,'guid':title,'protocol':protocol,'provider':'Fiction',
                    'size':10,'url':'https://example.invalid/'+title,'assessment':{
                        'score':score,'qualityRank':rank,'eligible':not reasons,
                        'identityMatches':selectable,'selectable':selectable,'reasons':list(reasons)}})
            first=add('First','usenet',5,2)
            by_quality=add('Second','usenet',90,1)
            by_protocol=add('Third','torrent',100,3)
            manual=add('Manual','usenet',110,reasons=('Outside this profile',))
            blocked=add('Wrong','usenet',110,reasons=('Wrong title',),selectable=False)
            results=jobs.choices(1)
            self.assertEqual([r['id'] for r in results],[first,by_quality,by_protocol,manual,blocked])
            self.assertEqual([r['decision']['status'] for r in results],['first','alternative','alternative','manual','unavailable'])
            self.assertEqual(results[0]['decision']['basis'],'quality')
            self.assertEqual([r['decision']['basis'] for r in results[1:3]],['quality','protocol'])
            self.assertNotIn('url',results[0])
            jobs.set_preference('torrent-first')
            self.assertEqual(jobs.choices(1)[0]['id'],by_protocol)
            jobs.reject(1,by_protocol)
            self.assertEqual(jobs.choices(1)[0]['id'],first)
