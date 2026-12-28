"""Administrator video policies; no media or network side effects."""
import json
import math
from .episode_identity import episode_count


def validate(value):
    if not isinstance(value,dict) or set(value)-{'sizes','upgrades','seasonPacks','corrections'}:
        raise ValueError('Check the video policy fields.')
    sizes=value.get('sizes',[])
    if not isinstance(sizes,list) or len(sizes)>50:
        raise ValueError('Use at most 50 quality size definitions.')
    result=[];names=set()
    for row in sizes:
        if not isinstance(row,dict) or set(row)!={'quality','minimum','preferred','maximum'}:
            raise ValueError('Each size definition needs a quality and three MB/min values.')
        name=row['quality']
        if not isinstance(name,str) or not 1<=len(name)<=80 or name in names or any(c in name for c in '\r\n\0'):
            raise ValueError('Use a unique quality name for each size definition.')
        values=[row[key] for key in ('minimum','preferred','maximum')]
        if any(type(v) not in (int,float) or not math.isfinite(v) for v in values) or not 0<=values[0]<=values[1]<=values[2]<=5000 or values[2]<=0:
            raise ValueError('Use 0 ≤ minimum ≤ preferred ≤ maximum, up to 5,000 MB/min.')
        names.add(name);result.append(dict(row))
    upgrades=value.get('upgrades',False)
    if type(upgrades) is not bool:raise ValueError('Choose whether to monitor quality upgrades.')
    packs=value.get('seasonPacks',False)
    if type(packs) is not bool:raise ValueError('Choose whether to search season packs.')
    corrections=value.get('corrections','ignore')
    if corrections not in ('ignore','prefer','upgrade'):
        raise ValueError('Choose how to handle corrected releases.')
    return {'sizes':result,'upgrades':upgrades,'seasonPacks':packs,'corrections':corrections}


def policy(definition):
    return validate(definition.get('videoPolicy',{}))


def limits(definition,quality,item,unit):
    rows=policy(definition)['sizes']
    row=next((r for r in rows if r['quality']==quality),None)
    if row is None:return None
    duration=unit.get('runtime') if unit.get('episode') or unit.get('_pack') else item.get('runtime')
    if type(duration) not in (int,float) or not math.isfinite(duration) or not 0<duration<=1440*episode_count(unit):
        return {'verified':False}
    return {'verified':True,'minutes':duration,**{key:row[key]*duration*1024**2 for key in ('minimum','preferred','maximum')}}


def better(definition,current,candidate):
    """Quality first, then format score, stopping at both configured cutoffs."""
    settings=policy(definition)
    if not settings['upgrades'] or not candidate.get('eligible'):return False
    profile=definition.get('profile',{})
    if not definition.get('source') or not profile.get('upgradeAllowed'):return False
    tiers=profile.get('items',[])
    cutoff=next((len(tiers)-i for i,t in enumerate(tiers) if t.get('name')==profile.get('cutoff') and t.get('allowed')),0)
    rank=current.get('qualityRank',0);new_rank=candidate.get('qualityRank',0)
    if not rank or not new_rank or not cutoff:return False
    if new_rank>rank:return rank<cutoff
    if new_rank<rank:return False
    score=current.get('customFormatScore',0);new_score=candidate.get('customFormatScore',0)
    if settings['corrections']=='upgrade' and new_score>=score:
        old=current.get('correction',{})
        new=candidate.get('correction',{})
        if (old and new and new['family']==old['family'] and new['revision']>old['revision']
                and candidate.get('quality')==current.get('quality')
                and (new['kind']=='proper' or new['group']==old['group'])):
            return True
    score_cutoff=profile.get('cutoffFormatScore',0)
    return score_cutoff>0 and score<score_cutoff and new_score>score and new_score-score>=max(1,profile.get('minUpgradeFormatScore',1))


def can_improve(definition,current):
    """Cheap upper bound: never search when configured cutoffs cannot improve."""
    profile=definition.get('profile',{})
    settings=policy(definition)
    if not settings['upgrades'] or not definition.get('source') or not profile.get('upgradeAllowed'):return False
    tiers=profile.get('items',[]);rank=current.get('qualityRank',0)
    cutoff=next((len(tiers)-i for i,t in enumerate(tiers) if t.get('name')==profile.get('cutoff') and t.get('allowed')),0)
    if not rank or not cutoff:return False
    if settings['corrections']=='upgrade' and current.get('correction',{}).get('revision',9)<9:
        return True
    if rank<cutoff and any(t.get('allowed') and len(tiers)-i>rank for i,t in enumerate(tiers)):return True
    score=current.get('customFormatScore',0);maximum=sum(max(0,f.get('score',0)) for f in definition.get('formats',[]))
    return (score<profile.get('cutoffFormatScore',0) and maximum-score>=max(1,profile.get('minUpgradeFormatScore',1)))


def baseline(definition,assessment):
    """Known earlier qualities retain their order even when no longer selected."""
    result=dict(assessment);tiers=definition.get('profile',{}).get('items',[])
    for index,tier in enumerate(tiers):
        if result.get('quality') in tier.get('items',[tier.get('name')]):
            result['qualityRank']=len(tiers)-index;result['qualityGroup']=tier.get('name');break
    return result


def save(db,principal,identity,value):
    if not principal.is_admin:raise PermissionError('Only administrators can change video policies.')
    if type(identity) is not int:raise ValueError('Choose a video profile.')
    row=db.execute('SELECT definition FROM quality_profile WHERE id=?',(identity,)).fetchone()
    if not row:raise ValueError('Choose a video profile.')
    definition=json.loads(row[0])
    if isinstance(value,dict) and 'corrections' not in value:
        value=dict(value,corrections=policy(definition)['corrections'])
    checked=validate(value)
    if checked['upgrades'] and (not definition.get('source') or not definition.get('profile',{}).get('upgradeAllowed') or not definition.get('acquisitionReady')):
        raise ValueError('Upgrades require an activated guide profile that allows upgrades.')
    definition['videoPolicy']=checked
    with db:db.execute('UPDATE quality_profile SET definition=? WHERE id=?',(json.dumps(definition),identity))
    return checked
