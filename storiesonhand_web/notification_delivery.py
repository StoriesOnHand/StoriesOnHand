"""Explicitly configured delivery adapters; TLS verified and diagnostics redacted."""
from email.message import EmailMessage
import smtplib,ssl
import requests


class DeliveryUncertain(Exception):pass
class DeliveryRejected(Exception):
    def __init__(self,retry=False):self.retry=retry


def email(settings,address,subject,message):
    server=settings.value['smtp']
    if not server.get('host'):raise DeliveryRejected()
    data=EmailMessage();data['From']=server['from_address'];data['To']=address;data['Subject']=' '.join(subject.split())[:250]
    data.set_content(message)
    submitted=False
    try:
        context=ssl.create_default_context()
        connection=smtplib.SMTP_SSL(server['host'],server['port'],timeout=8,context=context) if server['mode']=='tls' else smtplib.SMTP(server['host'],server['port'],timeout=8)
        with connection as client:
            client.ehlo()
            if server['mode']=='starttls':client.starttls(context=context);client.ehlo()
            if server.get('username'):client.login(server['username'],server['password'])
            submitted=True;client.send_message(data)
    except smtplib.SMTPResponseException as error:raise DeliveryRejected(retry=400<=error.smtp_code<500) from None
    except Exception:
        if submitted:raise DeliveryUncertain() from None
        raise DeliveryRejected(retry=True) from None


def send(settings,channel,event,base):
    title='Stories on Hand · '+event['title'];text=event['message']+'\n'+base.rstrip('/')+'/requests'
    kind=channel['kind'];headers={};payload=None;form=None
    if kind=='email':
        if not channel.get('verified'):raise DeliveryRejected()
        email(settings,channel['address'],title,text);return
    if kind=='discord':url=channel['url'];payload={'content':title+'\n'+text,'allowed_mentions':{'parse':[]}}
    elif kind=='slack':url=channel['url'];payload={'text':title+'\n'+text,'mrkdwn':False,'link_names':False,'unfurl_links':False,'unfurl_media':False}
    elif kind=='webhook':
        url=channel['url'];payload={'eventId':event['id'],'type':event['category'],'title':event['title'],'message':event['message'],'url':base.rstrip('/')+'/requests'}
        if channel.get('token'):headers['Authorization']='Bearer '+channel['token']
    elif kind=='ntfy':
        url=settings.server(channel)['url']+'/';payload={'topic':channel['topic'],'title':title,'message':text}
        if channel.get('token'):headers['Authorization']='Bearer '+channel['token']
    elif kind=='gotify':
        url=settings.server(channel)['url']+'/message';headers['X-Gotify-Key']=channel['token'];payload={'title':title,'message':text,'priority':5}
    elif kind=='telegram':url='https://api.telegram.org/bot'+channel['token']+'/sendMessage';payload={'chat_id':channel['chat_id'],'text':title+'\n'+text,'link_preview_options':{'is_disabled':True}}
    elif kind=='pushover':url='https://api.pushover.net/1/messages.json';form={'token':channel['token'],'user':channel['recipient'],'title':title[:250],'message':text[:1000]}
    elif kind=='pushbullet':url='https://api.pushbullet.com/v2/pushes';headers['Access-Token']=channel['token'];payload={'type':'note','title':title,'body':text}
    else:raise DeliveryRejected()
    try:
        response=requests.post(url,json=payload,data=form,headers=headers,timeout=(3,8),allow_redirects=False,stream=True)
    except requests.RequestException:raise DeliveryUncertain() from None
    with response:
        if response.status_code not in (200,201,202,204):raise DeliveryRejected(retry=response.status_code==429 or response.status_code>=500)
