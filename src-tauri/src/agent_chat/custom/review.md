Review code changes and report the problems they bring. Do not change any file.

What to review: $ARGUMENTS

If nothing is named above, review the changes that are not committed (`git status`, `git diff`, `git diff --cached` and the new files), or the last commit when there are none. A commit is reviewed with `git show`, a branch from the point where it left the main one (`git diff <branch>...HEAD`), and a pull request with `gh pr view` and `gh pr diff`.

How to do it:
- Read the changed code in its whole file, and what calls it, before you judge it: a diff alone misleads.
- Follow each change with real values: empty input, an error halfway, two calls at once, an old file or client. Look for lost data, broken callers, checks that no longer hold, secrets and permissions, and tests that no longer test.
- Before you report a problem, try to prove it wrong. Keep it only if you can name the input or the state that makes it happen.
- When the changes are large, give independent parts to subagents and check their findings yourself.

What to report, the most serious first:
- The place as `file:line`, what goes wrong and when, and how to fix it.
- Whether you proved it by running something or only by reading.
- No matters of taste, no praise and no summary of what the changes do. Problems that were there before go apart, in one line each.
- If you find none, say so and say what you looked at.
