from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from storiesonhand_web.engine import copy_verified
from storiesonhand_web.services import ServiceError


class CopyTests(unittest.TestCase):
    def test_copy_reads_source_once_and_verifies_destination(self):
        with tempfile.TemporaryDirectory() as directory:
            src=Path(directory)/'fictional'; dst=Path(directory)/'staging'
            contents=b'fictional bytes'*120000
            src.write_bytes(contents)
            original=Path.open
            opened=[]
            def track(path,*args,**kwargs):
                opened.append((path,args[0]))
                return original(path,*args,**kwargs)
            with patch.object(Path,'open',track):
                copy_verified(src,dst,src.stat())
            self.assertEqual(opened.count((src,'rb')),1)
            self.assertEqual(opened.count((dst,'rb')),1)
            self.assertEqual(dst.read_bytes(),contents)

    def test_rejects_changed_source(self):
        with tempfile.TemporaryDirectory() as directory:
            src=Path(directory)/'fictional'; dst=Path(directory)/'staging'
            src.write_bytes(b'old'); expected=src.stat()
            src.write_bytes(b'changed bytes')
            with self.assertRaises(ServiceError):
                copy_verified(src,dst,expected)
