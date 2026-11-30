"""Worker ownership survives a graceful process overlap without duplicate work."""
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock,call,patch
import os,tempfile,threading,unittest
from storiesonhand_web.engine import Engine


class WorkerRestartTests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory();self.addCleanup(self.temp.cleanup)
        self.engine=Engine({'data_dir':self.temp.name},None)

    def test_overlapping_old_worker_is_retried_before_recovery_or_acquisition(self):
        lock=Mock(side_effect=[BlockingIOError(),BlockingIOError(),None])
        fcntl=SimpleNamespace(flock=lock,LOCK_EX=1,LOCK_NB=2)
        with patch.dict('sys.modules',{'fcntl':fcntl}),patch.object(self.engine.stop,'wait',return_value=False) as waits,patch.object(self.engine,'_run_locked') as run:
            self.engine.run()
        self.assertEqual(lock.call_count,3);self.assertEqual(waits.call_args_list,[call(.25),call(.5)]);run.assert_called_once()
        self.assertTrue(all(entry.args[0].closed for entry in lock.call_args_list))

    def test_stop_interrupts_wait_and_never_runs_recovery_or_acquisition(self):
        def old_worker(*args):self.engine.stop.set();raise BlockingIOError()
        lock=Mock(side_effect=old_worker);fcntl=SimpleNamespace(flock=lock,LOCK_EX=1,LOCK_NB=2)
        with patch.dict('sys.modules',{'fcntl':fcntl}),patch.object(self.engine,'_run_locked') as run:self.engine.run()
        run.assert_not_called();lock.assert_called_once();self.assertTrue(lock.call_args.args[0].closed)

    def test_backoff_is_capped_for_long_overlap(self):
        attempts=0
        def old_worker(*args):
            nonlocal attempts
            attempts+=1
            if attempts==9:self.engine.stop.set()
            raise BlockingIOError()
        fcntl=SimpleNamespace(flock=old_worker,LOCK_EX=1,LOCK_NB=2)
        with patch.dict('sys.modules',{'fcntl':fcntl}),patch.object(self.engine.stop,'wait',return_value=False) as waits,patch.object(self.engine,'_run_locked') as run:self.engine.run()
        self.assertEqual(attempts,9);self.assertEqual([row.args[0] for row in waits.call_args_list],[.25,.5,1,2,2,2,2,2,2]);run.assert_not_called()

    @unittest.skipUnless(os.name=='posix','Actual native worker locking runs on Linux.')
    def test_linux_real_lock_handoff_and_failure_release(self):
        import fcntl
        path=Path(self.temp.name)/'native-worker.lock';attempted=threading.Event();entered=threading.Event();errors=[]
        original=fcntl.flock
        def observed(guard,flags):attempted.set();return original(guard,flags)
        def worker():
            try:self.engine.run()
            except Exception as error:errors.append(type(error).__name__)
        with path.open('a') as old:
            original(old,fcntl.LOCK_EX|fcntl.LOCK_NB)
            with patch.object(fcntl,'flock',side_effect=observed),patch.object(self.engine,'_run_locked',side_effect=lambda:entered.set()):
                thread=threading.Thread(target=worker);thread.start()
                try:
                    self.assertTrue(attempted.wait(1));self.assertFalse(entered.is_set())
                    original(old,fcntl.LOCK_UN);self.assertTrue(entered.wait(2))
                finally:self.engine.stop.set();thread.join(3)
            self.assertFalse(thread.is_alive());self.assertEqual(errors,[])
        self.engine.stop.clear()
        with patch.object(self.engine,'_run_locked',side_effect=RuntimeError('fictional startup failure')),self.assertRaises(RuntimeError):self.engine.run()
        with path.open('a') as next_worker:original(next_worker,fcntl.LOCK_EX|fcntl.LOCK_NB)
