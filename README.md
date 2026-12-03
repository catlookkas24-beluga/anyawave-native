AnyaWave Update summary 03/12/26

	1. 	Fixed Voice 4006 "Session is no longer valid" (aw-voice/src/connection.rs)
	•	The old code stripped the port from the voice endpoint, so the socket went to port 443 and was closed on every identify.
	•	The port is now kept (e.g. :2096), and an empty endpoint is checked before connecting.
	2. 	SoundCloud skips DRM-protected tracks (aw-engine/src/sources/soundcloud.rs)
	•	Added has_stream() and search_streamable() to filter out tracks with no MP3 stream.
	•	Tracks that only offer cbc-/ctr-encrypted-hls are no longer picked (DRM is not supported).
	•	A directly-linked track that is DRM-only now returns a clear error: "only has DRM-encrypted streams".
	3. 	Metadata-only track matcher (plugins/resolve.rs)
	•	Searches 20 playable results and picks the highest-scoring one.
	•	If none are playable, it returns "no playable SoundCloud match".
	4. 	scsearch: (plugins/soundcloud.rs)
	•	Hides unplayable results and caps the list at 15 entries.

Status: builds successfully. Live testing on Render is still pending. Suggested checks:

	•	Have the bot join voice channels repeatedly and confirm 4006 no longer appears.
	•	Play Spotify/Apple Music/YouTube tracks that previously failed with "no MP3 stream" and see whether a playable upload is matched.
	•	Try a DRM-only SoundCloud link directly and confirm the new error message.

Known limit: songs whose only SoundCloud version is DRM-protected will still not play.
