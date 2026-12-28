"""Resolve release/development Compose contracts without builds, pulls or a daemon."""
from pathlib import Path
import json,os,shutil,subprocess,unittest,tempfile

ROOT=Path(__file__).resolve().parents[1]
IMAGE='ghcr.io/storiesonhand/storiesonhand:v0.7.2'


class ComposeDistributionTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if not shutil.which('docker'):raise unittest.SkipTest('Compose contract checks require the Docker Compose CLI')
        result=subprocess.run(['docker','compose','version'],capture_output=True,text=True,timeout=15)
        if result.returncode:raise unittest.SkipTest('The Docker Compose CLI is unavailable')

    def config(self,*files,image=''):
        command=['docker','compose','--env-file',str(ROOT/'.env.example'),'--profile','tools']
        for name in files:command.extend(['-f',str(ROOT/name)])
        environment=dict(os.environ,STORIESONHAND_IMAGE=image,STORIESONHAND_BIND_ADDRESS='127.0.0.1',STORIESONHAND_PORT='18187',PROJECT_REPOSITORY_URL='https://forge.example.invalid/Stories/Stories')
        result=subprocess.run([*command,'config','--format','json'],cwd=ROOT,env=environment,capture_output=True,text=True,timeout=20)
        self.assertEqual(result.returncode,0,'The public Compose example must resolve without a registry or Docker daemon.')
        return json.loads(result.stdout)

    def test_default_release_runs_both_services_from_one_prebuilt_channel_without_builds(self):
        resolved=self.config('compose.yaml');self.assertEqual(resolved['name'],'storiesonhand')
        services=resolved['services']
        self.assertEqual(set(services),{'setup','storiesonhand'})
        for service in services.values():self.assertEqual(service['image'],IMAGE);self.assertNotIn('build',service);self.assertEqual(service['pull_policy'],'always')
        self.assertEqual(services['setup']['network_mode'],'none')
        self.assertEqual(services['setup']['command'],['python','-m','storiesonhand_web.bootstrap','--prepare'])
        self.assertTrue(services['storiesonhand']['read_only'])
        self.assertEqual(services['storiesonhand']['environment']['STORIESONHAND_VIDEO_ONLY'],'1')
        self.assertEqual(services['storiesonhand']['ports'][0]['host_ip'],'127.0.0.1')
        self.assertTrue(next(v for v in services['storiesonhand']['volumes'] if v['target']=='/config')['read_only'])

    def test_single_service_starter_uses_private_volumes_and_prebuilt_image(self):
        resolved=self.config('compose.starter.yaml',image='registry.example.invalid/other:fixture')
        self.assertEqual(resolved['name'],'storiesonhand')
        self.assertEqual(set(resolved['services']),{'storiesonhand'})
        app=resolved['services']['storiesonhand']
        self.assertEqual(app['image'],IMAGE)
        self.assertEqual(app['pull_policy'],'always')
        self.assertNotIn('build',app)
        self.assertNotIn('user',app)
        self.assertEqual(app['ports'][0]['host_ip'],'127.0.0.1')
        self.assertEqual({(v['type'],v['source'],v['target']) for v in app['volumes']},
                         {('volume','data','/data'),('volume','testing','/testing')})
        self.assertTrue(app['read_only'])
        self.assertEqual(app['cap_drop'],['ALL'])
        source=(ROOT/'compose.starter.yaml').read_text(encoding='utf-8')
        expanded=source.replace('      # - /path/to/downloads','      - /fictional/downloads').replace('      # - /path/to/library','      - /fictional/library')
        with tempfile.TemporaryDirectory(prefix='soh-starter-') as folder:
            path=Path(folder)/'compose.yaml';path.write_text(expanded,encoding='utf-8')
            mounts={v['target']:v for v in self.config(path)['services']['storiesonhand']['volumes']}
        self.assertTrue(mounts['/downloads']['read_only'])
        self.assertFalse(mounts['/library'].get('read_only',False))

    def test_commented_shared_media_example_preserves_source_permissions_and_setup_isolation(self):
        source=(ROOT/'compose.yaml').read_text(encoding='utf-8')
        for suffix in ('/downloads:ro','/library:rw'):
            self.assertIn(suffix,source)
        expanded=source.replace('      # - /path/to/downloads','      - /fictional/downloads').replace('      # - /path/to/library','      - /fictional/library')
        with tempfile.TemporaryDirectory(prefix='stories-compose-contract-') as folder:
            path=Path(folder)/'compose.yaml';path.write_text(expanded,encoding='utf-8')
            resolved=self.config(path)
        mounts={v['target']:v for v in resolved['services']['storiesonhand']['volumes']}
        self.assertTrue(mounts['/downloads']['read_only'])
        self.assertFalse(mounts['/library'].get('read_only',False));self.assertNotIn('/existing',mounts)
        self.assertEqual({v['target'] for v in resolved['services']['setup']['volumes']},{'/config','/data','/testing'})

    def test_explicit_development_override_builds_and_uses_local_image_without_registry_pull(self):
        services=self.config('compose.yaml','compose.build.yaml')['services']
        for service in services.values():
            self.assertEqual(service['image'],'storiesonhand:local');self.assertEqual(Path(service['build']['context']),ROOT)
            self.assertEqual(service['pull_policy'],'never')
        self.assertEqual(services['setup']['network_mode'],'none')
        self.assertTrue(services['storiesonhand']['read_only'])
        self.assertEqual(services['storiesonhand']['environment']['STORIESONHAND_VIDEO_ONLY'],'1')

    def test_public_demo_and_site_share_the_prebuilt_release_and_explicit_image_override(self):
        for files in (('compose.public.example.yaml',),):
            for image in ('', 'registry.example.invalid/storiesonhand:reviewed-fixture'):
                services=self.config(*files,image=image)['services']
                for service in services.values():self.assertEqual(service['image'],image or IMAGE);self.assertNotIn('build',service)
        public=self.config('compose.public.example.yaml')
        self.assertTrue(public['networks']['public-preview']['internal'])
        for service in public['services'].values():self.assertNotIn('ports',service);self.assertNotIn('volumes',service)
        # The starter intentionally has plain values, unaffected by unrelated environment overrides.
        for service in self.config('compose.yaml',image='registry.example.invalid/other:fixture')['services'].values():self.assertEqual(service['image'],IMAGE)
