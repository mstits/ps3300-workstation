//! A table of numbers with one row a frame: the plain data the stages pass each other.

/// Rows of equal width, row after row.
#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    pub cols: usize,
    pub data: Vec<f64>,
}

impl Table {
    /// A table of `rows` rows, every cell `fill`.
    pub fn filled(rows: usize, cols: usize, fill: f64) -> Table {
        Table { cols, data: vec![fill; rows * cols] }
    }

    /// A table from its cells, row after row.
    pub fn from_data(cols: usize, data: Vec<f64>) -> Table {
        debug_assert!(cols > 0 && data.len().is_multiple_of(cols));
        Table { cols, data }
    }

    pub fn rows(&self) -> usize {
        self.data.len().checked_div(self.cols).unwrap_or(0)
    }

    pub fn row(&self, i: usize) -> &[f64] {
        &self.data[i * self.cols..(i + 1) * self.cols]
    }

    pub fn row_mut(&mut self, i: usize) -> &mut [f64] {
        &mut self.data[i * self.cols..(i + 1) * self.cols]
    }

    /// Rows `from` up to `to` as a table of their own.
    pub fn slice(&self, from: usize, to: usize) -> Table {
        Table { cols: self.cols, data: self.data[from * self.cols..to * self.cols].to_vec() }
    }

    /// One column, top to bottom.
    pub fn column(&self, j: usize) -> Vec<f64> {
        (0..self.rows()).map(|i| self.data[i * self.cols + j]).collect()
    }
}

/// The stretches of a mask that are true, as (first frame, one past the last).
pub fn runs(mask: &[bool]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, &on) in mask.iter().enumerate() {
        match (on, start) {
            (true, None) => start = Some(i),
            (false, Some(from)) => {
                out.push((from, i));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(from) = start {
        out.push((from, mask.len()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_hands_out_its_rows_and_columns() {
        let mut table = Table::filled(2, 3, 0.0);
        table.row_mut(1).copy_from_slice(&[4.0, 5.0, 6.0]);
        assert_eq!(table.rows(), 2);
        assert_eq!(table.row(0), &[0.0, 0.0, 0.0]);
        assert_eq!(table.column(2), vec![0.0, 6.0]);
        assert_eq!(table.slice(1, 2).data, vec![4.0, 5.0, 6.0]);
    }

    #[test]
    fn runs_finds_each_stretch() {
        let mask = [false, true, true, false, true];
        assert_eq!(runs(&mask), vec![(1, 3), (4, 5)]);
        assert_eq!(runs(&[true, true]), vec![(0, 2)]);
        assert!(runs(&[false, false]).is_empty());
        assert!(runs(&[]).is_empty());
    }
}
