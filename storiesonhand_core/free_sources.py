"""An editorial starting shelf with rights links, not an unverified file index.

Links open the publisher's own download page. This module never scrapes a
restricted feed, joins a lending queue, downloads files, or infers a license
from a title's age. No personal configuration is needed to browse it.
"""
from copy import deepcopy

STANDARD='https://standardebooks.org'
BLENDER_LICENSE='https://creativecommons.org/licenses/by/3.0/'


def book(slug,title,author,year,description):
    return {'id':'standard:'+slug,'kind':'book','title':title,'authors':[author],
            'year':year,'language':'en','description':description,'source':'Standard Ebooks',
            'sourceUrl':STANDARD+'/ebooks/'+slug,'rightsUrl':STANDARD+'/uncopyright',
            'rightsLabel':'Public domain in the United States','rightsRegion':'US',
            'attribution':author+'; ebook edition by Standard Ebooks',
            'cover':'/assets/free-covers/'+slug.replace('/','_')+'.jpg',
            'actionLabel':'Get the ebook','format':'EPUB and other reader formats'}


OFFERS=[
    book('jane-austen/pride-and-prejudice','Pride and Prejudice','Jane Austen',1813,'Family expectations, first impressions, and a romance that refuses to go smoothly.'),
    book('mary-shelley/frankenstein','Frankenstein','Mary Shelley',1818,'A scientist creates life, then struggles with his responsibility to it.'),
    book('bram-stoker/dracula','Dracula','Bram Stoker',1897,'Letters and journals trace a vampire’s journey from Transylvania to England.'),
    book('h-g-wells/the-time-machine','The Time Machine','H. G. Wells',1895,'A traveller visits humanity’s distant future.'),
    book('h-g-wells/the-war-of-the-worlds','The War of the Worlds','H. G. Wells',1898,'An invasion changes ordinary life in Victorian England.'),
    book('arthur-conan-doyle/a-study-in-scarlet','A Study in Scarlet','Arthur Conan Doyle',1887,'The first case that brings Sherlock Holmes and Dr. Watson together.'),
    book('lewis-carroll/alices-adventures-in-wonderland','Alice’s Adventures in Wonderland','Lewis Carroll',1865,'A curious child follows a rabbit into a world of impossible rules.'),
    book('l-frank-baum/the-wonderful-wizard-of-oz','The Wonderful Wizard of Oz','L. Frank Baum',1900,'Dorothy and her companions follow a yellow brick road in search of home.'),
    {'id':'blender:big-buck-bunny','kind':'movie','title':'Big Buck Bunny','authors':['Blender Foundation'],
     'year':2008,'language':'en','description':'An animated short about a gentle rabbit and three troublesome woodland neighbours.',
     'source':'Blender Foundation','sourceUrl':'https://peach.blender.org/download/',
     'cover':'/assets/free-covers/big-buck-bunny.jpg',
     'rightsUrl':'https://peach.blender.org/about/','licenseUrl':BLENDER_LICENSE,
     'rightsLabel':'Creative Commons Attribution 3.0','rightsRegion':'License terms apply',
     'attribution':'© 2008 Blender Foundation / www.bigbuckbunny.org · CC BY 3.0',
     'actionLabel':'Watch or download','format':'Animated short · Official download options'},
    {'id':'blender:sintel','kind':'movie','title':'Sintel','authors':['Blender Foundation'],
     'year':2010,'language':'en','description':'A young woman searches for a dragon she once befriended.',
     'source':'Blender Foundation','sourceUrl':'https://durian.blender.org/download/',
     'cover':'/assets/free-covers/sintel.jpg',
     'rightsUrl':'https://durian.blender.org/about/','licenseUrl':BLENDER_LICENSE,
     'rightsLabel':'Creative Commons Attribution 3.0','rightsRegion':'License terms apply',
     'attribution':'© 2010 Blender Foundation / durian.blender.org · CC BY 3.0',
     'actionLabel':'Watch or download','format':'Animated short · Official download options'},
]


def catalog(query='',kind='all'):
    if kind not in ('all','book','movie'):raise ValueError('Choose books, movies, or both.')
    if not isinstance(query,str) or len(query)>150:raise ValueError('Keep the search under 150 characters.')
    terms=query.casefold().split()
    return [dict(deepcopy(item),provider='free-source',providerId=item['id'],ref='free-source:'+item['kind']+':'+item['id'])
            for item in OFFERS if (kind=='all' or item['kind']==kind)
            and all(term in ' '.join([item['title'],*item['authors'],item['source']]).casefold() for term in terms)]


def response(items):
    return {'items':items,'curated':True,'automaticImports':False,
            'message':'Read and watch through the original publisher. No subscription needed.',
            'rightsNote':'Public-domain status varies by country. Follow the linked rights statement and keep any required credits. Free to stream does not mean free to download.',
            'audienceNote':'Free does not mean suitable for every age. Your account’s content restrictions still apply.'}
