# Contributing

Stories on Hand is in public beta. Discuss substantial changes before
opening a pull request, preserve imported license notices, and contribute code
you have the right to license under the project's AGPL-3.0-only terms.

Use fictional test data. Keep private hosts, credentials, account mappings and
library paths outside source. Never publish captures from a real user's session.

Run `python scripts/check_repository.py`, `python -m unittest discover -s tests -q`
and `node --check storiesonhand_web/static/app.js`. Container changes also need a clean
build and isolated startup check. Passing checks are required; automated test
results are not code reviews or authorization to replace existing services.

Explain the behavior changed, relevant limitations, and the checks performed.
Do not claim complete compatibility with replaced applications from scaffolding
or mocked tests alone. See [REPLACEMENT_REVIEW.md](REPLACEMENT_REVIEW.md).
