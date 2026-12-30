import sqlite3
from contextlib import closing
import unittest
from pathlib import Path

from storiesonhand_core.library import Principal
from storiesonhand_core.naming import Naming,DEFAULTS,clean,render,validate,values


class NamingTests(unittest.TestCase):
    def test_nested_arr_groups_and_missing_optional_metadata(self):
        template='{Movie CleanTitle} {(Release Year)} {imdb-{ImdbId}} {edition-{Edition Tags}} {[Quality Full]}'
        data=values({'title':'A Movie: Again','year':2020,'imdbId':'tt1234567'}, {})
        name,missing=render(template,data)
        self.assertEqual(name,'A Movie Again (2020) {imdb-tt1234567}')
        self.assertEqual(missing,['Edition Tags','Quality Full'])
        self.assertEqual(render('{Movie Title} ({Release Year})',values({'title':'A Movie'},{}))[0],'A Movie')

    def test_unsafe_or_unknown_templates_fail_before_saving(self):
        for field,value in [('movieFolder','../{Movie Title}'),('movieFile','{Unknown Secret}'),
                            ('episodeFile','{Series Title} - {absolute}'),('seasonFolder','Season'),
                            ('movieFile','{Movie Title'),('movieFile','{Movie Title}{season:999}'),
                            ('movieFile','{Movie Title}'+chr(0))]:
            with self.subTest(field=field,value=value),self.assertRaises(ValueError):validate({field:value})

    def test_clean_is_portable_and_utf8_bounded(self):
        self.assertEqual(clean('CON'),'_CON')
        self.assertEqual(clean('A: B?'),'A - B_')
        self.assertEqual(clean('A: B?',dict(DEFAULTS,replaceIllegalCharacters=False,colonReplacement='delete')),'A B')
        self.assertLessEqual(len(clean('語'*200).encode()),200)
        self.assertNotIn(chr(0),clean('bad'+chr(0)+'name'))

    def test_identifiers_are_not_invented_or_parsed_from_a_release(self):
        data=values({'title':'Movie','provider':'tmdb','providerId':'../../bad','imdbId':'not-an-id','tvdbId':False},{})
        self.assertEqual([data[k] for k in ('tmdbid','imdbid','tvdbid')],['','',''])

    def test_verified_daily_special_and_multi_episode_examples(self):
        preview=Naming.preview({'animeFile':'{Series TitleYear} - S{season:00}E{episode:00} - {absolute:000}'})
        self.assertIn('/Season 00/',preview['paths']['special'])
        self.assertIn('2026-11-28',preview['paths']['daily'])
        self.assertTrue(preview['paths']['anime'].endswith('S02E03 - 015.mkv'))
        self.assertIn('S01E01-E03',preview['paths']['multiple'])
        self.assertIn('S01E01-03',Naming.preview({'multiEpisodeStyle':'range'})['paths']['multiple'])
        self.assertTrue(preview['sampleOnly'])

    def test_settings_persist_and_members_cannot_change_them(self):
        with closing(sqlite3.connect(':memory:')) as db:
            service=Naming(db)
            with self.assertRaises(PermissionError):service.save(Principal(2),{'renameMovies':False})
            service.save(Principal(1,is_admin=True),{'movieFile':'{Movie Title} ({Release Year}) {imdb-{ImdbId}}'})
            self.assertIn('ImdbId',Naming(db).get()['movieFile'])
            self.assertTrue(Naming(db).get()['renameEpisodes'])

    def test_original_filename_uses_stem_without_duplicate_extension(self):
        name,_=render('{Original Filename}',values({'title':'Movie'}, {},Path('release.mkv')))
        self.assertEqual(name,'release')

    def test_server_presets_and_long_unicode_titles(self):
        from storiesonhand_core.naming import video_presets
        presets=video_presets()
        for name,tag in [('Plex','{tmdb-45678}'),('Jellyfin / Emby','[tmdbid-45678]')]:
            template=presets[name]
            paths=Naming.preview(template)['paths']
            self.assertIn(tag,paths['multiple'])
            self.assertIn('S01E01-E03',paths['multiple'])
            self.assertIn('Season 00/',paths['special'])
            self.assertIn('S00E01',paths['special'])
            data=values(dict(title='風'*120+' (2011)',year=2011),dict(season=11,episode=125,name='風'*200))
            stem=render(template['episodeFile'],data)[0]
            self.assertLessEqual(len(stem.encode()),200)
            self.assertIn('(2011) - S11E125',stem)
            self.assertEqual(stem.count('(2011)'),1)
            self.assertNotIn('tmdb',render(template['seriesFolder'],data)[0])

    def test_optional_audio_and_video_tags(self):
        fields=values({'title':'Fixture','_namingMetadata':dict(audioCodec='EAC3',audioChannels='5.1',
                      dynamicRange='HDR',videoBitDepth=10,audioLanguages=['ja','en']),
                      '_release':dict(releaseGroup='Test')},{})
        for audio in ('{[MediaInfo AudioCodec}{ MediaInfo AudioChannels]}','{[MediaInfo AudioCodec}{ MediaInfo AudioChannels}]'):
            template='{Movie Title} {[MediaInfo VideoDynamicRangeType]}'+audio+'{MediaInfo AudioLanguagesAll}[{MediaInfo VideoBitDepth}bit]{-Release Group}'
            self.assertEqual(render(template,fields)[0],'Fixture [HDR][EAC3 5.1][ja, en][10bit]-Test')
            self.assertEqual(render(template,values({'title':'Fixture'},{}))[0],'Fixture')

    def test_reviewed_release_quality_and_formats_remain_distinct_from_stream_metadata(self):
        item={'title':'Fictional Movie','_namingMetadata':{'quality':'1080p','videoCodec':'AVC'},
              '_release':{'qualityTitle':'WEBDL-1080p','qualityFull':'WEBDL-1080p','customFormats':['WEB Tier 01']}}
        name,_=render('{Movie Title} [{Quality Full}] [{Custom Formats}] [{MediaInfo VideoCodec}]',values(item,{}))
        self.assertEqual(name,'Fictional Movie [WEBDL-1080p] [WEB Tier 01] [AVC]')


if __name__=='__main__':unittest.main()
