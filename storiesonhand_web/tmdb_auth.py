"""TMDB's documented v3 key and API Read Access Token authentication."""

def authentication(value):
    value=value.strip() if isinstance(value,str) else ''
    if not value or any(c in value for c in ('\r','\n','\0')):raise ValueError('Enter a TMDB API key or API Read Access Token.')
    bearer=value[:7].casefold()=='bearer '
    token=value[7:].strip() if bearer else value
    if not token:raise ValueError('Enter a TMDB API key or API Read Access Token.')
    if bearer or token.count('.')==2:return {'headers':{'Authorization':'Bearer '+token},'params':{}}
    return {'headers':{},'params':{'api_key':token}}
