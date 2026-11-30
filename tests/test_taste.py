import unittest
from storiesonhand_core.taste import profile,rank


class TasteTests(unittest.TestCase):
    def test_all_history_counts_not_only_the_latest(self):
        history=[{'ref':str(index),'genreIds':[28]} for index in range(8)]+[{'ref':'latest','genreIds':[10749]}]
        self.assertEqual(profile(history)[28],8)
        self.assertEqual(profile(history)[10749],1)

    def test_same_series_is_not_counted_once_per_duplicate_volume(self):
        self.assertEqual(profile([{'ref':'series','genreIds':[14]}]*40)[14],1)

    def test_different_users_tastes_rank_different_titles(self):
        candidates=[{'ref':'action','genreIds':[28]},{'ref':'romance','genreIds':[10749]}]
        self.assertEqual(rank(candidates,[{'ref':'a','genreIds':[28]}])[0]['ref'],'action')
        self.assertEqual(rank(candidates,[{'ref':'b','genreIds':[10749]}])[0]['ref'],'romance')

    def test_unwanted_and_already_requested_titles_are_excluded(self):
        candidates=[{'ref':'seen','genreIds':[28]},{'ref':'rejected','genreIds':[28]},{'ref':'new','genreIds':[28]}]
        result=rank(candidates,[{'ref':'seen','genreIds':[28]},{'ref':'rejected','genreIds':[28],'feedback':-1}])
        self.assertEqual([item['ref'] for item in result],['new'])


class ExplainTests(unittest.TestCase):
    def test_score_is_share_of_top_three_interests_and_names_strongest_first(self):
        from storiesonhand_core.taste import explain
        history=[{'ref':f'a{i}','genreIds':[878]} for i in range(5)]+[{'ref':f'b{i}','genreIds':[53]} for i in range(3)]+[{'ref':'c','genreIds':[18]},{'ref':'d','genreIds':[18]}]
        reasons=explain([{'ref':'both','genreIds':[53,878]},{'ref':'drama','genreIds':[18]},{'ref':'none','genreIds':[99]}],history)
        self.assertEqual(reasons['both'],{'score':80,'genres':['Sci-Fi','Thriller']})
        self.assertEqual(reasons['drama'],{'score':20,'genres':['Drama']})
        self.assertNotIn('none',reasons)

    def test_no_history_means_no_explanations(self):
        from storiesonhand_core.taste import explain
        self.assertEqual(explain([{'ref':'x','genreIds':[28]}],[]),{})

    def test_rank_still_orders_by_the_same_score(self):
        history=[{'ref':'h','genreIds':[878]}]
        ranked=rank([{'ref':'other','genreIds':[35]},{'ref':'scifi','genreIds':[10765]}],history)
        self.assertEqual(ranked[0]['ref'],'scifi')
