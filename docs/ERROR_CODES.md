# Stories on Hand diagnostic codes

In **Settings → Errors & Logs**, search for the code to find all retained incidents of one type. Use the separate reference to find one group of repeated incidents on this server. Copy report includes the app version at copy time, UTC times and sanitized details. Check the report before sharing it. Reviewing an entry does not retry the operation.

Codes keep their meaning across releases. Add a new code for a different cause. Never recycle a retired code.

| Code | Meaning | First check |
|---|---|---|
| SOH-METADATA-SIDECAR-FAILED | The optional video metadata file could not be saved. | Check the writable destination and folder permissions. The app preserves existing NFO files. |
| SOH-RECYCLE-FAILED | Recycle-bin cleanup needs attention. | Open Settings → Recycle bin. Check the retained item, approved writable folders and current administrator access before retrying. Do not delete the recycle-bin folder manually. |
| SOH-CATALOG-TMDB-MISSING | The movie/show catalog is not connected. | Open Settings → Connections → TMDB and add your API key or API Read Access Token. Library scanning and write access are separate settings. |
| SOH-CATALOG-TMDB-REJECTED | TMDB rejected its saved credential. | Test the TMDB connection under Settings → Connections. Both v3 API keys and API Read Access Tokens are supported; keep credentials out of reports. |
| SOH-CATALOG-TMDB-BUSY | TMDB is limiting requests. | Wait before retrying. Existing media is unchanged. |
| SOH-CATALOG-TMDB-UNREACHABLE | The server could not reach TMDB. | Test TMDB in Settings → Connections and check the server’s outbound network, DNS and proxy settings. |
| SOH-AUDIOBOOK-FAILED | Audiobook library work could not finish. | Open Settings → Audiobooks, check its status and selected libraries, then retry. |
| SOH-SUBTITLE-FAILED | Subtitle work could not finish. | Open Settings → Subtitles, check the job message and provider connection, then retry. |
| SOH-ENGINE-PAUSED | Automatic downloads were paused. | Resume acquisition in Connections when you are ready. |
| SOH-ENGINE-RESUMED | Automatic downloads were resumed. | Follow their progress in Activity. |
| SOH-SERVICE-SAVED | A connection was saved and verified. | No action needed. |
| SOH-APP-FAILED | An action could not finish. | Refresh the page and check its current status before trying again. If this repeats, copy the error reference and report it. |
| SOH-APP-INVALID-TYPE | A screen sent information the app could not process. | Refresh and try once more. If it repeats, report the error reference and the button you used. |
| SOH-SERVICE-FAILED | A connected service did not complete a check. | Open Connections, check that the service is running, then use Test connection. Check its address and saved API key or sign-in. |
| SOH-APP-CHECK-FAILED | An action did not pass its checks. | Review the message shown when it failed and the related settings. Check the current status before trying again. Use the error reference if you need help. |
| SOH-CATALOG-FAILED | A catalog did not respond. | Try again later. If it continues, test the catalog connection and check the provider’s availability. |
| SOH-FEED-DIRECT | A direct indexer feed did not respond correctly. | Check the latest feed status under System → Release rules. Test the affected indexer and verify its endpoint and credentials. |
| SOH-FEED-FAILED | New-release checking is temporarily unavailable. | Test Prowlarr and review its indexer status. The app will check the feed again later. |
| SOH-ENGINE-FAILED | A request stopped unexpectedly. | Open Activity, find the job number in Details and review its status. Check Connections before retrying. Report the reference if it repeats. |
| SOH-ENGINE-WAITING | A request could not contact a required service. | Check Connections and make sure Prowlarr and the selected download client are running. |
| SOH-IMPORT-FAILED | A completed download could not be imported. | Check Activity for the job. Review its download path mapping, library write access and free space before retrying. |
| SOH-IMPORT-REJECTED | A downloaded copy did not pass validation. | Review the job in Activity. Its identity, language, quality or file may not match the request; choose another version if needed. |
| SOH-STORAGE-FULL | There is not enough free space for this work. | Check free space on both app storage and the library. Free space or review the configured free-space reserve before retrying. |
| SOH-STORAGE-PERMISSION | The app could not access a required file or folder. | Review the mounted folders, their permissions and approved library write roots. Do not change or delete your original download. |
| SOH-READING-FAILED | A chapter could not be downloaded or checked. | Check the reading source in a browser. A removed chapter, login requirement or source restriction needs review; access restrictions are not bypassed. |
| SOH-PUBLIC-FAILED | A free edition could not be downloaded or checked. | Open the publisher page and check the offered file, language and rights statement. If they still match, review storage and the connection before retrying. |
| SOH-INVENTORY-READING-PARTIAL | Some reading folders could not be read. | Check the app user’s read and traverse access on the mounted reading folders, then refresh library matching. |
| SOH-INVENTORY-FAILED | A library refresh did not finish. | Check the media-server connection and folder mappings, then refresh library matching. Very large or invalid files may need review. |
| SOH-READER-FAILED | A reading account could not be prepared. | Test the reader connection and review default library access. Existing reader accounts and passwords are kept. |
| SOH-NOTIFICATION-FAILED | A notification could not be sent. | Review notification settings and test the configured destination. Check its mail or chat service before trying again. |
| SOH-BACKUP-FAILED | A scheduled backup did not finish. | Check app-storage free space and permissions. Keep your previous verified backups and private key configuration. |
| SOH-LIST-FAILED | An import list could not be refreshed. | Check that the list is still public and available, then review its saved provider settings. |
