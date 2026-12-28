"""Display-only storage planning, never an acquisition limit or quality promise."""
import re


def size_estimate(profile, application):
    text=re.sub(r'<[^>]+>',' ',str(profile.get('trash_description','')))
    published=[]
    for media,label in (('Movie','Per movie'),('TV','Per episode')):
        match=re.search(r'Average\s+'+media+r'\s+Sizes?\s*[:~≈-]*\s*(\d+(?:\.\d+)?)\s*(?:to|[-–])\s*(\d+(?:\.\d+)?)\s*(gb|mb)',text,re.I)
        if match:
            low,high=map(float,match.group(1,2));factor=.001 if match[3].lower()=='mb' else 1
            if 0<low<=high:published.append({'label':label,'minimumGB':round(low*factor,2),'maximumGB':round(high*factor,2),'source':'guide-description'})
    if published:return {'items':published,'note':'Published guide estimate; actual releases vary.'}
    quality=str(profile.get('cutoff') or '')
    if not re.search(r'(?:480|576|720|1080|2160)',quality):
        allowed=[i.get('name','') for i in profile.get('items',[]) if i.get('allowed')]
        quality=allowed[0] if allowed else ''
    resolution=next((n for n in (2160,1080,720,576,480) if str(n) in quality),None)
    if resolution is None:return {'items':[],'note':'This profile does not provide enough information for a size estimate.'}
    remux='remux' in quality.casefold()
    # Transparent planning assumptions, not purported TRaSH size recommendations.
    rates=({2160:(40,90),1080:(20,40)} if remux else {}).get(resolution)
    if rates is None:rates={2160:(12,28),1080:(4,10),720:(1.5,4),576:(.8,2),480:(.6,1.5)}[resolution]
    durations=[('Per movie',120)] if application=='radarr' else [('Per TV episode',45),('Per anime episode',24)]
    items=[{'label':label,'minimumGB':round(rates[0]*60*minutes/8000,2),
            'maximumGB':round(rates[1]*60*minutes/8000,2),'minutes':minutes,
            'bitrateMbps':list(rates),'quality':quality,'source':'planning'} for label,minutes in durations]
    return {'items':items,'note':'Planning estimate at the preferred quality using assumed total bitrates; not a published TRaSH size target or download limit. Actual size depends on runtime, codec, audio and release.'}
