"""Regional movie release windows from TMDB's release-date records."""
from datetime import date, datetime, timezone
import json
import re

WINDOWS = {'announced', 'cinema', 'home'}


def validate(value):
    if not isinstance(value, dict) or set(value)-{'fallbackCountry'} != {'window', 'country'}:
        raise ValueError('Choose a release window and a two-letter country code.')
    if not isinstance(value['window'], str) or value['window'] not in WINDOWS:
        raise ValueError('Choose announced, theatrical or home release.')
    if not isinstance(value['country'], str) or not re.fullmatch('[A-Za-z]{2}', value['country']):
        raise ValueError('Enter a two-letter country code such as US or GB.')
    result = {'window': value['window'], 'country': value['country'].upper()}
    if 'fallbackCountry' in value:
        other=value['fallbackCountry']
        if value['window']!='home' or not isinstance(other,str) or not re.fullmatch('[A-Za-z]{2}',other) or other.upper()==result['country']:
            raise ValueError('Choose a different fallback country for home releases.')
        result['fallbackCountry']=other.upper()
    return result


def policy(db):
    row = db.execute("SELECT value FROM engine_setting WHERE key='movie-window'").fetchone()
    return validate(json.loads(row[0])) if row else {'window': 'home', 'country': 'US'}


def reconcile_dates(incoming, stored):
    """Keep regional dates and their observation time together across late responses."""
    def stamp(record):
        value = record.get('releaseDatesCheckedAt')
        return value if type(value) in (int, float) and value > 0 else 0

    if 'regionalReleaseDates' not in incoming or stamp(incoming) < stamp(stored):
        for key in ('regionalReleaseDates', 'releaseDatesCheckedAt'):
            if key in stored:
                incoming[key] = stored[key]
            else:
                incoming.pop(key, None)


def regional_dates(groups):
    result = {}
    for group in groups if isinstance(groups,list) else ():
        if not isinstance(group,dict):
            continue
        country = group.get('iso_3166_1')
        if not isinstance(country, str) or not re.fullmatch('[A-Z]{2}', country):
            continue
        dates = result.setdefault(country, {})
        records = group.get('release_dates')
        for record in records if isinstance(records,list) else ():
            if not isinstance(record,dict):
                continue
            kind = record.get('type')
            if type(kind) is not int or kind not in (2, 3, 4, 5):
                continue
            try:
                day = date.fromisoformat(record['release_date'][:10]).isoformat()
            except (KeyError, TypeError, ValueError):
                continue
            windows = ('cinema', 'home') if kind in (4, 5) else ('cinema',)
            for window in windows:
                dates[window] = min(dates.get(window, day), day)
    return result


def record_streaming(regions, row, provider_id, checked):
    # The observation is evidence of availability, never an inferred premiere.
    if type(row.get('id')) is not int or str(row['id'])!=str(provider_id) or row.get('status')!='Released':return
    sources=row.get('watch/providers')
    markets=sources.get('results') if isinstance(sources,dict) else None
    if not isinstance(markets,dict) or not checked:return
    observed=datetime.fromtimestamp(checked,timezone.utc).date().isoformat()
    for country,market in markets.items():
        if not re.fullmatch('[A-Z]{2}',country) or not isinstance(market,dict):continue
        if any(type(p.get('provider_id')) is int and p['provider_id']>0
               for key in ('flatrate','free','ads','rent') if isinstance(market.get(key),list)
               for p in market[key] if isinstance(p,dict)):
            if not regions.get(country,{}).get('home'):
                regions.setdefault(country,{})['streamingConfirmedOn']=observed


def release_country(item, settings):
    country=settings['country']
    dates=item.get('regionalReleaseDates')
    if settings['window']=='home' and settings.get('fallbackCountry') and isinstance(dates,dict):
        local=dates.get(country)
        if local is None or isinstance(local,dict) and not (local.get('home') or local.get('streamingConfirmedOn')):
            other=settings['fallbackCountry']
            if isinstance(dates.get(other),dict) and (dates[other].get('home') or dates[other].get('streamingConfirmedOn')):
                return other
    return country


def waiting(item, settings, today=None):
    if item['kind'] != 'movie' or settings['window'] == 'announced':
        return None
    country = release_country(item, settings)
    window = settings['window']
    regions = item.get('regionalReleaseDates')
    dates = regions.get(country) if isinstance(regions,dict) else None
    day = dates.get(window) if isinstance(dates,dict) else None
    if window=='home' and isinstance(dates,dict) and not day:day=dates.get('streamingConfirmedOn')
    label = 'theatrical or home' if window == 'cinema' else 'digital or physical'
    try:
        released = date.fromisoformat(day)
    except (TypeError,ValueError):
        return f'Waiting for a confirmed {label} release date in {country}.'
    if released > (today or datetime.now(timezone.utc).date()):
        return f'Waiting for the {label} release in {country} on {day}.'
    return None


def card_timing(item, settings, today=None):
    """Describe provider dates, independently of ownership and actual job holds."""
    today = today or datetime.now(timezone.utc).date()
    if item['kind'] in ('tv', 'anime'):
        try:
            day = date.fromisoformat(item.get('firstAirDate'))
        except (TypeError, ValueError):
            return {}
        verb = 'Premieres' if day > today else 'Premiered'
        return {'message': f'{verb} {day}'}
    if item['kind'] != 'movie':
        return {}
    hold = waiting(item, settings, today)
    if hold:
        return {'message': hold}
    country = release_country(item, settings)
    try:
        market=item['regionalReleaseDates'][country]
        if not market.get('home') and market.get('streamingConfirmedOn'):
            return {'message':f"{country} streaming confirmed on {market['streamingConfirmedOn']}"}
        home = date.fromisoformat(item['regionalReleaseDates'][country]['home'])
    except (KeyError, TypeError, ValueError):
        return {}
    return {'message': f'{country} home release {home}'}
