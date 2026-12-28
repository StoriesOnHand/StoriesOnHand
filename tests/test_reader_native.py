import json
import unittest
from storiesonhand_web.reader_accounts import NativeReader,native_admin
from storiesonhand_web.services import ServiceError


class Response:
    def __init__(self,value=None,status=200,chunks=None):
        self.status_code=status;self.chunks=chunks if chunks is not None else [json.dumps(value).encode()]
    def __enter__(self):return self
    def __exit__(self,*args):pass
    def iter_content(self,size):yield from self.chunks


class Transport:
    def __init__(self,*responses):self.responses=list(responses);self.calls=[]
    def request(self,method,url,**kwargs):
        self.calls.append((method,url,kwargs));return self.responses.pop(0)


class ReaderNativeTests(unittest.TestCase):
    def test_stream_limit_redirect_and_malformed_json_fail_without_response_body(self):
        for response in (Response(status=302),Response(chunks=[b'x'*65536]*32),Response(chunks=[b'not json'])):
            transport=Transport(response);reader=NativeReader('kavita',{'url':'https://reader.example.invalid'},transport)
            with self.assertRaises(ServiceError) as error:reader.call('GET','/probe')
            self.assertFalse(transport.calls[0][2]['allow_redirects']);self.assertTrue(transport.calls[0][2]['stream'])
            self.assertNotIn('not json',str(error.exception))

    def test_grimmory_admin_flag_aliases_and_unknown_permissions_fail_closed(self):
        for flag in ('admin','isAdmin','permissionAdmin'):
            self.assertTrue(native_admin({'permissions':{flag:True}}))
            self.assertFalse(native_admin({'permissions':{flag:False}}))
        for value in ({},{'permissions':{}},{'permissions':{'admin':'false'}},{'permissions':None}):
            with self.assertRaises(ServiceError):native_admin(value)

    def test_grimmory_member_cannot_link_a_native_administrator(self):
        for flag in ('admin','isAdmin','permissionAdmin'):
            transport=Transport(Response({'accessToken':'fictional-session-value'}),Response({'id':4,'username':'member','permissions':{flag:True},'assignedLibraries':[{'id':1}]}))
            reader=NativeReader('grimmory',{'url':'https://reader.example.invalid'},transport)
            with self.assertRaises(ServiceError):reader.identify('member','fictional-password')

    def test_grimmory_library_update_preserves_profile_without_changing_permissions_or_password(self):
        member={'id':4,'username':'member','name':'Reader Member','email':'member@example.invalid','permissions':{'admin':False},'assignedLibraries':[{'id':2}]}
        admin={'permissions':{'admin':True}}
        responses=[Response({'accessToken':'fictional-administrator-session'}),Response(admin),Response(member),Response(member),Response({'accessToken':'fictional-administrator-session'}),Response(admin),Response(dict(member,assignedLibraries=[{'id':1}]))]
        transport=Transport(*responses)
        reader=NativeReader('grimmory',{'url':'https://reader.example.invalid','username':'administrator','password':'fictional-admin-password'},transport)
        reader.assign_libraries('4','member',[1])
        update=next(call[2]['json'] for call in transport.calls if call[0]=='PUT')
        self.assertEqual(update,{'name':'Reader Member','email':'member@example.invalid','assignedLibraries':[1]})
        self.assertNotIn('permissions',update);self.assertNotIn('password',update)

    def test_kavita_setup_never_invites_when_upstream_would_log_setup_links(self):
        transport=Transport();reader=NativeReader('kavita',{'url':'https://reader.example.invalid','api_key':'fictional-key'},transport)
        with self.assertRaises(ServiceError):reader.create('member',{'password':'fictional-password'},[1],lambda *_:None)
        self.assertEqual(transport.calls,[])


if __name__=='__main__':unittest.main()
