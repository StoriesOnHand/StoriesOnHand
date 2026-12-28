import unittest
from storiesonhand_core.profile_sizes import size_estimate


class SizeEstimateTests(unittest.TestCase):
    def test_published_range_takes_precedence(self):
        data=size_estimate({'trash_description':'Average Movie Sizes ~ 15 to 30gb per Movie','cutoff':'WEB 1080p'},'radarr')
        self.assertEqual(data['items'],[{'label':'Per movie','minimumGB':15.0,'maximumGB':30.0,'source':'guide-description'}])

    def test_movie_and_episode_estimates_have_explicit_assumptions(self):
        movie=size_estimate({'cutoff':'WEB 1080p'},'radarr')['items'][0]
        tv,anime=size_estimate({'cutoff':'WEB 1080p'},'sonarr')['items']
        self.assertEqual(movie['minutes'],120);self.assertEqual(tv['minutes'],45);self.assertEqual(anime['minutes'],24)
        self.assertEqual(movie['maximumGB'],9.0)
        self.assertLess(anime['maximumGB'],tv['maximumGB'])
        self.assertEqual(movie['source'],'planning')

    def test_remux_is_not_presented_as_an_encode_and_unknown_has_no_invented_range(self):
        remux=size_estimate({'cutoff':'Remux-2160p'},'radarr')['items'][0]
        encode=size_estimate({'cutoff':'WEB-2160p'},'radarr')['items'][0]
        self.assertGreater(remux['minimumGB'],encode['maximumGB'])
        self.assertEqual(size_estimate({'cutoff':'Unknown'},'radarr')['items'],[])
