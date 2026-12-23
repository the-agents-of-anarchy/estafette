# 2026-12-22 — failures

## Seventeen red CI runs went unread until the owner named them

What happened: What happened on origin: main at 19a8be81 failed CI on 2026-12-08, and 16 pushes of integration/build-estafette failed it from 2026-12-22T21:31Z to 2026-12-23T05:05Z. I pushed every one of the 16 and read no result. The owner reported it at 12:17 on 2026-12-23.

Mechanism: After each push I checked the exit code of git push and the branch state, never the CI run the push started, since the pushes held records alone and I took them as unable to break a gate. The gate audits Cargo.lock against an advisory list that changes without a commit of ours: three advisories on serde_json 1.0.154, dated 2026-12-06, turned every later run red. The convention ci-watch names pushes to main alone.

Correction: The two causes went to two agents at 12:20 on 2026-12-23. From now I read the CI conclusion of every push to origin, of any branch, before the next push, and I push nothing more until the raise of serde_json is in.
