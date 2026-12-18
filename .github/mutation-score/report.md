# Australian calendar mutation cases
2026-12-13 UTC · [Commit 3681153f059b63b8c9ec578be198f44bf9f75e2f](https://github.com/ryanduguid/OzFPA/commit/3681153f059b63b8c9ec578be198f44bf9f75e2f)
**100.0%** · 4 of 4 named changes caught in pyfpa/au/calendar.py.
Each case uses one baseline and one changed copy with the same pytest test.

- test_fy_year_boundary · caught
- test_fy_quarter_labels_track_july_start · caught
- test_fy_half_labels · caught
- test_fy_month_range_covers_july_to_june · caught

The baseline suite passed 18 tests. Each change ran in a fresh Python process. Only an assertion failure in its named test counts as caught.

### Reproduce the checks

~~~sh
uv sync --locked --extra dev --no-install-project --no-build
.venv/bin/python -m pytest -q tests/test_au_calendar.py
GITHUB_SHA=$(git rev-parse HEAD) cargo run --manifest-path .github/mutation-score/Cargo.toml --locked -- .venv/bin/python
~~~

## Updates

This is the last verified result for the scope above. To refresh it, run the manual mutation workflow on the default branch, check the evidence and submit the report and badge together for review. A failed run leaves the last verified result in place.
