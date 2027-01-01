# Pot law readings

The readings the shipped pot law table, `reference/calibration/pot_law.json`, was built from:
one file per panel, 8472 readings each, from the wide sweep of 2026-12-10.

| File | Panel |
| :--- | :--- |
| readings_L.csv | LEFT |
| readings_C.csv | CENTER |
| readings_R.csv | RIGHT |

Each row is one reading, under the header `pot,ten_bit,cents`:

- `pot`: the pot, by pitch class.
- `ten_bit`: the 10-bit value sent by 41h dump.
- `cents`: what the key sounded, drift-corrected against the anchors.

The sweep's method is in the lab notebook, under
[Wide pot tables (2026-12-10)](../../measured-response.md#wide-pot-tables-2026-12-10).

## Rebuild the table

Run from the repo root. Each run adds one panel to the file `--out` names. The default `--out` is
the shipped table, so write to a new file and compare:

```bash
out=$(mktemp -d)/pot_law.json
python3 -I scripts/measure/pot_law_table.py --panel LEFT reference/calibration/pot_law_readings/readings_L.csv --measured 2026-12-10 --out "$out"
python3 -I scripts/measure/pot_law_table.py --panel CENTER reference/calibration/pot_law_readings/readings_C.csv --measured 2026-12-10 --out "$out"
python3 -I scripts/measure/pot_law_table.py --panel RIGHT reference/calibration/pot_law_readings/readings_R.csv --measured 2026-12-10 --out "$out"
cmp "$out" reference/calibration/pot_law.json
```

The three runs rebuild the shipped table byte for byte, so `cmp` prints nothing. The test
`the_pot_law_readings_ship_beside_the_table` fails if a file the table names is missing here or
holds a different number of rows.
