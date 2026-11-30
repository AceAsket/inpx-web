# Reading goals and achievements

The standalone server advertises the `readingGoals` capability in `get-config.clientApi.features`. Web and Android use the same authenticated WebSocket action, `reading-goals`. Send the signed-in profile and CSRF token as for other personal library commands. The catalog of 15 goal templates and 15 illustrated badges is in `shared/reading-goals.json`.

| operation | fields | result |
| --- | --- | --- |
| get | zone | Goals and counts, earned badges, supporting books and notes, shelves, and daily text-reading seconds |
| save | id, goal, zone, optional replace | Current view. Reusing an existing ID without replace acknowledges the original save |
| remove | id, zone | Current view with previously earned badges retained |
| activity | events | Acknowledgement after saving the intervals |
| taste / pick | id, bookUid, zone | Mark a first chapter read or choose which of the three books to continue |
| visit | bookUid, markId | Check the age of a note belonging to this profile |

`calendar` maps local epoch days to seconds spent reading text. Days with activity appear even for sessions shorter than a minute. `calendarComplete: true` includes the profile’s full recorded history, and `calendarThroughDay` identifies the last day covered by that snapshot. Older servers return a rolling 84-day window.

`zone` is the UTC offset in minutes (positive east). A goal keeps the offset selected at creation. Each activity event supplies the catalog UID, mode (`text` or `audio`), Unix start and end in seconds, and optionally `chapter: true` after crossing the first chapter boundary. A batch can contain up to 128 intervals, each at most six hours. Send only foreground text reading or actual audio playback. Overlapping intervals count once per book and mode, and once across books for the reading calendar.

Goals refer to catalog book UIDs. Series membership and shelf ownership come from the server. Completion of a reread requires an initial finish, an explicit reread goal, a return below the completion threshold and a subsequent finish. Existing completed positions and dated notes can contribute immediately. Time-based awards require actual recorded activity. Profile export includes goals, earned badges and their evidence. Reimporting overlapping history merges the intervals.
