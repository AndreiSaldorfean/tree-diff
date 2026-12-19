# Repository workflow

This repository uses Versioner to manage Git workflows.

Before starting any task:
- Run `versioner policy --json`.
- Follow all configured commit and branching rules.
- Check `versioner branch --json`.
- Never commit directly to protected branches.

Before committing:
- Organize changes into atomic commits.
- Validate proposed commits using `versioner plan --json`.
- Validate each message using `versioner validate --check-branch`.
- Run the relevant tests.

Before merging:
- Run `versioner route --json`.
- Respect the required merge destinations.

Before releasing:
- Run `versioner readiness --json`.
- Obtain human approval before preparing or publishing releases.

If any validation fails, resolve the problem before continuing.
