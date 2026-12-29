at_github_status_without_answer := "97"
at_github_seconds_between_asks := "10"
at_github_seconds_waited_for_answer := "2310"
at_github_ssh_options_ending_a_dead_line := "-o ConnectTimeout=30 -o ServerAliveInterval=10 -o ServerAliveCountMax=3"

[doc("Run a recipe of this project on GitHub's Linux machines over the tracked and staged files of this worktree as they stand and end with the exit status it had there, by just at-github <recipe> <arguments>: reads the current branch, the tracked files with their uncommitted changes and the new files that are staged, and sends no untracked file; pushes by force to origin, which is public, one commit of that tree as try/<branch>, leaving index, branch and worktree as they are; waits for the answer in tried/<branch> and prints its log; ends a call of git over ssh on a dead line after some 30 seconds unless GIT_SSH_COMMAND is set; refuses a HEAD on no branch, and untracked files that git does not ignore, naming them, so stage what the check needs and ignore the rest; and, where it refuses, where origin refuses the push or is not reached, where a later push takes try/<branch> or where no answer comes in time, says what stands and ends with a status that no recipe uses")]
[group('verify')]
[no-exit-message]
[positional-arguments]
at-github recipe *arguments:
    #!/usr/bin/env bash
    set -euo pipefail
    end_without_answer() { printf 'at-github: %s\n' "$1" >&2; exit {{ at_github_status_without_answer }}; }
    branch="$(git branch --show-current)"
    [[ -n "$branch" ]] || end_without_answer "HEAD is on no branch, so there is no try/ branch to push to; nothing was pushed"
    untracked_files="$(git ls-files --others --exclude-standard)"
    [[ -z "$untracked_files" ]] || end_without_answer "nothing was pushed, since these files are untracked; stage what the check needs and ignore the rest:
    $untracked_files"
    configured_ssh="$(git config --get core.sshCommand || echo ssh)"
    export GIT_SSH_COMMAND="${GIT_SSH_COMMAND:-$configured_ssh {{ at_github_ssh_options_ending_a_dead_line }}}"
    index="$(mktemp)"
    trap 'rm -f "$index"' EXIT
    cp "$(git rev-parse --git-path index)" "$index"
    GIT_INDEX_FILE="$index" git add --update
    tree="$(GIT_INDEX_FILE="$index" git write-tree)"
    words="$(printf '%s\0' "$@" | base64 | tr -d '\n')"
    commit="$(git commit-tree "$tree" -p HEAD -m "just $1, run at GitHub" -m "$words")"
    if ! git_said="$(git push --porcelain --force origin "$commit:refs/heads/try/$branch" 2>&1)"; then
        case "$git_said" in
            *$'\n!'* | *'Permission denied ('* | *'ERROR: '*) verdict="origin refused" ;;
            *) verdict="origin was not reached for" ;;
        esac
        end_without_answer "$verdict the push of $commit to try/$branch; git said:
    $git_said"
    fi
    printf 'at-github: pushed %s as try/%s, waiting for its answer in tried/%s\n' "$commit" "$branch" "$branch" >&2
    SECONDS=0
    while (( SECONDS < {{ at_github_seconds_waited_for_answer }} )); do
        sleep {{ at_github_seconds_between_asks }}
        if git fetch --quiet --no-tags origin "refs/heads/tried/$branch" 2>/dev/null; then
            read -r _ answered_commit _ status <<<"$(git log -1 --format=%s FETCH_HEAD)"
            if [[ "$answered_commit" == "$commit" ]]; then
                git show FETCH_HEAD:log
                [[ -n "$status" ]] || end_without_answer "the run over $commit ended before the recipe did"
                printf 'at-github: just %s ended at GitHub with status %s\n' "$1" "$status" >&2
                exit "$status"
            fi
        fi
        pushed_tip="$(git ls-remote origin "refs/heads/try/$branch" 2>/dev/null)" || continue
        [[ "$pushed_tip" == "$commit"* ]] \
            || end_without_answer "try/$branch no longer holds $commit, so its run is ended and no answer will come"
    done
    end_without_answer "no answer for $commit within {{ at_github_seconds_waited_for_answer }} seconds; it was pushed as try/$branch and its run may still be going"
