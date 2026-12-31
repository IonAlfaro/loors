Write the `AGENTS.md` of this project: what an agent needs to know to work on it and could not guess. If the file is there, improve it and keep what is still true.

What the user wants it to say: $ARGUMENTS

Look first at the README, the build and test configuration, the CI workflows, any rules written for other tools (`CLAUDE.md`, `.cursor/rules`, `.github/copilot-instructions.md`) and some of the code. Then write, briefly:
- The commands to build, check and test, and how to run a single test. Try them when they are quick; do not write one that you have not seen work or found in the CI.
- How the project is laid out, only where the names do not say it.
- The conventions that the code follows and a newcomer would break.
- What must not be done: generated files, slow or dangerous commands.

Leave out what any programmer knows and what can be read in one file. Under 150 lines.
