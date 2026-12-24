# 2026-12-22 — failures

## Seventeen red CI runs went unread until the owner named them

What happened: What happened on origin: main at 19a8be81 failed CI on 2026-12-08, and 16 pushes of integration/build-estafette failed it from 2026-12-22T21:31Z to 2026-12-23T05:05Z. I pushed every one of the 16 and read no result. The owner reported it at 12:17 on 2026-12-23.

Mechanism: After each push I checked the exit code of git push and the branch state, never the CI run the push started, since the pushes held records alone and I took them as unable to break a gate. The gate audits Cargo.lock against an advisory list that changes without a commit of ours: three advisories on serde_json 1.0.154, dated 2026-12-06, turned every later run red. The convention ci-watch names pushes to main alone.

Correction: The two causes went to two agents at 12:20 on 2026-12-23. From now I read the CI conclusion of every push to origin, of any branch, before the next push, and I push nothing more until the raise of serde_json is in.

## Send stamps written ahead of the clock

What happened: Between 21:20 and 21:27 on 2026-12-24 the lead wrote the sent stamps 21:26 and 21:35 in two messages to estafette--lead-omega and 21:40 in one to memento--steward, none read from the clock; the last ran 13 minutes ahead. The journal line on the push of 426f0ed9 carries a guessed 21:27, and the state file for lead-omega a guessed 21:25.

Mechanism: The message was composed in the same step as other calls, so no clock read stood before it, and the lead filled the field from its sense of time, as in the entry of 2026-11-14 in failures-lead-omega.md.

Correction: No stamp is written without a date read earlier in the same turn; without one the field is left out, as the skill tell orders. The next message to each of the two peers says that the stamps ran ahead.
