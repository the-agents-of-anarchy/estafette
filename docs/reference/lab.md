# Lab: remote machines for the multi-machine tests

Spec 3.15 tests 3, 15, and 22 to 28 need a second machine. The project skill `.claude/skills/run-hetzner-lab/` creates two Hetzner servers for one run, host A and host B, and tears them down when the run ends; read its SKILL.md before any `hcloud` command.

- Recipes: `just remote::help` lists them (module `just/remote.just`); `lab-up` brings the whole lab up, `down` deletes all of it.
- Use: `just remote::list` before creating, a deadline label on every resource, teardown the moment the run's last command exits; no server is held for a later run, since an idle one costs money.
- The Mac from which servers are created must hold the hourly deadline backstop (`launchctl list | grep com.estafette.lab-backstop`) before any creation; the install note is in the skill's SKILL.md.
- Credentials: hcloud context `estafette-lab` and key `~/.ssh/estafette_lab`, both held outside the repository.
