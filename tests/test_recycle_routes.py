"""Recycle-bin controls use existing session, admin and CSRF boundaries."""
import unittest
import test_video_operation_routes as fixtures


class RecycleRouteTests(unittest.TestCase):
    setUp=fixtures.VideoOperationRouteTests.setUp
    post=fixtures.VideoOperationRouteTests.post
    get=fixtures.VideoOperationRouteTests.get

    def test_retention_zero_through_thirty_and_shell(self):
        route='/api/admin/library/recycle-bin'
        with self.get(1,'/settings/recycle-bin') as shell:self.assertEqual(shell.status_code,200)
        self.assertEqual(self.get(1,route).json['retentionDays'],7)
        for days in (0,1,30):
            response=self.post(1,route+'/policy',{'retentionDays':days})
            self.assertEqual(response.status_code,200)
            self.assertEqual(self.get(1,route).json['retentionDays'],days)
        self.assertEqual(self.post(1,route+'/policy',{'retentionDays':31}).status_code,400)
        self.assertEqual(self.get(1,route+'?offset=-1').status_code,400)

    def test_member_and_csrf_protection(self):
        route='/api/admin/library/recycle-bin'
        self.assertEqual(self.get(self.member,route).status_code,403)
        self.assertEqual(self.post(self.member,route+'/policy',{'retentionDays':0}).status_code,403)
        self.assertEqual(self.post(1,route+'/policy',{'retentionDays':0},False).status_code,403)
        for operation in ('restore','purge'):
            self.assertEqual(self.post(self.member,route+'/'+'a'*32+'/'+operation,{'confirmation':'Fictional'}).status_code,403)
        self.assertEqual(self.get(1,route).json['retentionDays'],7)
