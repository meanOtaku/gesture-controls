# LiteWing flight recordings

Recordings the desktop app made of the LiteWing drone, 17 to 20 December 2026. Some are ground tests or
aborted starts. Each file is one gzipped CSV named by its local start time. Lines starting with `#` are
notes: the drone's settings and each change of flight phase. Later files have more columns.

The app saves new recordings to `drone-flights` in its own data folder, not here.

The scripts read plain CSV, so unpack one first:

    gunzip -k data/drone-flights/litewing-20261220-100931.csv.gz
    python3 scripts/litewing_slip.py data/drone-flights/litewing-20261220-100931.csv
