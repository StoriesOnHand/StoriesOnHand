import unittest
from storiesonhand_core.episode_identity import matches,evidence
from storiesonhand_core.acquisition import assess


class EpisodeIdentityTests(unittest.TestCase):
    def test_canonical_contradictions_cannot_hide_behind_audio_channels(self):
        unit={'season':1,'episode':2,'absolute':2}
        for value in ('Fictional.Anime.S01E03.720p.AAC.2.0.x265','Fictional.Anime.2024.AAC.2.0.720p','Fictional Anime - 2.0 AAC'):
            self.assertFalse(matches(value,unit,anime=True),value)
        result=assess({'title':'Fictional.Anime.S01E03.720p.AAC.2.0.x265','size':300_000_000,'protocol':'usenet'},
                      {'title':'Fictional Anime','kind':'anime'},unit)
        self.assertFalse(result['identityMatches']);self.assertFalse(result['selectable'])

    def test_absolute_fansub_labels_and_explicit_mapping(self):
        unit={'season':2,'episode':2,'absolute':14,'absoluteVerified':True}
        for value in ('[Fictional] Fictional Show - 014 [720p]','Fictional Show EP014v2 720p','014'):
            self.assertTrue(matches(value,unit,anime=True),value)
        for value in ('Fictional Show 2024 14bit 720p','Fictional Show [00000014] 720p','Fictional Show S01E14 - 014'):
            self.assertFalse(matches(value,unit,anime=True),value)
        self.assertTrue(matches('Fictional Show S01E14',dict(unit,scene={'season':1,'episode':14}),anime=True))
        self.assertFalse(matches('Fictional Show - 014',dict(unit,absoluteVerified=False),anime=True))
        for value in ('Fictional Show - 014-015 [720p]','Fictional Show EP014-015 720p','014-015','Fictional Show EP014+015'):
            self.assertFalse(matches(value,unit,anime=True,allow_opaque=True),value)

    def test_anime_mixed_labels_require_verified_agreement(self):
        unit=dict(season=2,episode=2,absolute=14,absoluteVerified=True)
        for suffix in ('S02.E02','S02E02 Episode 014','S02E02 [EP014] [1080p]','Season 02 EP014'):
            self.assertTrue(matches('Cloud Story '+suffix,unit,anime=True),suffix)
        for suffix in ('S02E02 - 015','S02E02 [EP015]','Season 01 S02E02','Season 03 EP014'):
            title='Cloud Story '+suffix
            self.assertFalse(matches(title,unit,anime=True,allow_opaque=True),suffix)
            result=assess(dict(title=title,size=300000000,protocol='usenet'),
                          dict(title='Cloud Story',kind='anime'),unit)
            self.assertFalse(result['identityMatches'])
        self.assertFalse(matches('S02E02 EP014',dict(unit,absoluteVerified=False),anime=True))
        self.assertTrue(matches('S02E02',dict(unit,absoluteVerified=False),anime=True))

    def test_dates_require_an_unambiguous_catalog_episode(self):
        unit={'season':3,'episode':2,'airDate':'2026-11-28','dateUnique':True}
        self.assertTrue(matches('Fictional.Show.2026.11.28.720p',unit))
        self.assertFalse(matches('Fictional.Show.2026.11.27.720p',unit))
        self.assertFalse(matches('Fictional.Show.2026.11.28.720p',dict(unit,dateUnique=False)))

    def test_multi_episode_files_and_opaque_names(self):
        unit={'season':1,'episode':2}
        for value in ('Fictional S01E02E03','Fictional S01E02-E03','Fictional S01E02-03','Fictional S01E02+E03','Fictional S01E02~03','Fictional 1x02x03','S01E02 S01E03'):
            self.assertFalse(matches(value,unit,allow_opaque=True),value)
        self.assertTrue(matches('opaque-client-file',unit,allow_opaque=True))
        self.assertFalse(matches('opaque-client-file',unit))
        self.assertTrue(matches('Fictional.S01E02.x264',unit))
        self.assertTrue(matches('Fictional.1x02.x265',unit))
        self.assertTrue(matches('Fictional.S01E02-x264',unit))
        self.assertTrue(matches('Fictional.1x02-x265',unit))
        for suffix in ('-x03','-x2640','-E264','-265'):
            self.assertFalse(matches('Fictional.S01E02'+suffix,unit))
