const ROUNDING_SLACK: f64 = 1.0 / 1024.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellOffset {
    pub index: usize,
    within: f64,
}

impl CellOffset {
    pub fn along(offset: f32, cell: f32, count: usize) -> Self {
        let last = count.saturating_sub(1);
        if offset.is_nan() || cell.is_nan() || cell <= 0.0 {
            return Self {
                index: 0,
                within: 0.0,
            };
        }
        let cells = (f64::from(offset) / f64::from(cell)).max(0.0) + ROUNDING_SLACK;
        let index = cells as usize;
        if index > last {
            return Self {
                index: last,
                within: 1.0,
            };
        }
        Self {
            index,
            within: (cells.fract() - ROUNDING_SLACK).max(0.0),
        }
    }

    pub fn in_cells_of(self, size: u32) -> u32 {
        let within = (self.within * f64::from(size) + ROUNDING_SLACK) as u32;
        u32::try_from(self.index)
            .unwrap_or(u32::MAX)
            .saturating_mul(size)
            .saturating_add(within.min(size.saturating_sub(1)))
    }
}
