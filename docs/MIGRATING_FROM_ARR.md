# Bring over Sonarr or Radarr settings

Open **Settings → Setup & services → Import from Sonarr / Radarr** as an
administrator. Choose the app, enter the address it is reachable at from
Stories on Hand (including its port or URL base), and provide its existing API
key from **Settings → General**. Your browser clears the key after submission.
Stories on Hand makes read-only requests to the old app and does not keep its
address or key.

1. Compare the before and after fields. Expand the sample paths to check how
   they would look with the proposed changes. Samples use fictional titles.
2. Select the fields you want. Pause new downloads in Stories on Hand and let
   active jobs finish or resolve them before applying. Settings changed since
   the preview must be compared again.
3. You can also opt in to the old app's list exclusions. These apply only when
   Stories on Hand creates new requests from automatic import lists. Radarr
   movies match by TMDB ID and Sonarr shows by TVDB ID. If Sonarr exclusions
   exist and the connected catalog can't verify a show's TVDB ID, the list
   skips it and reports why. Manual requests and previous imports aren't changed.
4. Open **Preview quality order and scores** for each profile you want to
   bring over. Quality tiers are shown highest first. Group membership,
   enabled qualities, and positive, negative and zero scores are preserved.
   Supported profiles can be assigned after import. Profiles with unsupported
   enabled qualities, scored rules or a source language restriction stay as
   review-only drafts. They are never applied using only part of the rules.
5. Check **Import history** for the changes. **Undo import** restores naming
   fields that still match the import and removes only its own exclusions and
   profiles. Profiles you assigned or edited later are kept.

This affects names used for future imports. It does not move, rename, scan or
delete media, change the source app, or turn on downloads. Incompatible naming
tokens and shared punctuation settings stay unchanged. Profile import never
changes defaults, folder assignments, existing requests or upgrade settings.
Native file validation still applies. Old per-quality size definitions,
monitoring choices, download clients, credentials and file paths are not
imported. Keep Sonarr and Radarr installed with their original data. Pause or
stop them before letting Stories on Hand manage the same writable folders.
