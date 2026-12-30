export const systemTasks=[
 ['Downloads & automation',[
  ['server','Release rules','Home release dates, region, fallback and feed status'],
  ['downloads','Downloads','Automation, retry cooldown and household sync'],
  ['seeding','Torrent seeding','Seed time, import delay and cleanup'],
  ['lists','Import lists','Automatically track titles from lists'],
  ['blocklist','Blocked titles','Review exclusions and unblock titles']
 ]],
 ['Library & migration',[
  ['naming','File naming','Plex, Jellyfin and Emby naming presets'],
  ['library-tools','Library tools','Rename or move videos, repair artwork, duplicates and imports'],
  ['subtitles','Subtitles','Languages, queue and folder rules'],
  ['migration','Sonarr & Radarr','Import settings and review active transfers'],
  ['seerr','Seerr history','Preview past requests before importing']
 ]],
 ['Server & maintenance',[
  ['history','Job history','Searches, transfers, imports and retries'],
  ['instance','Instance','Server preferences and configuration'],
  ['notifications-admin','Notifications','Delivery and alerts'],
  ['backups','Backups','Schedule, retention and manual backup'],
  ['diagnostics','Diagnostics','Health, uptime, database and storage']
 ]]
] as const;
export const indexerTasks=[
 ['catalog','Catalog','Find and configure built-in indexers'],
 ['direct','Direct indexers','API keys, Newznab and Torznab'],
 ['migration','Migration','Import from Prowlarr'],
 ['service','FlareSolverr','Check service health']
] as const;
export const allSystemTasks=systemTasks.flatMap(([,tasks])=>[...tasks]);
export const taskUrl=(tab:string,panel:string)=>'/settings?tab='+tab+'&panel='+panel;
