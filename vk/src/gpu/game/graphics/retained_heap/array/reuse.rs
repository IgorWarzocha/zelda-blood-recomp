//! A small complete table can be nominated by its first original resident
//! cell. Match the exact ordered physical cells, not descriptor bytes or a
//! material wrapper. Every caller still qualifies/retains its own targets.
use super::{super::resident::Cell, *};

const NOMINATIONS: usize = 4;
const COMPLETE_ROWS: usize = 64;

#[derive(Default)]
pub(in crate::gpu::game::graphics::retained_heap) struct CompleteTables(
    Mutex<[Weak<Array>; NOMINATIONS]>,
);

impl GraphicsHeapArray {
    pub(in crate::gpu::game::graphics::retained_heap) fn complete(
        device: &RetainedDevice,
        heap: &Arc<ResidentHeap>,
        descriptors: &[HeapDescriptor],
        work: &mut Work,
    ) -> Result<Option<(Self, bool)>, Error> {
        if !heap.shared || descriptors.len() > COMPLETE_ROWS {
            let Some(array) = Self::new(device, heap.clone(), descriptors.len() as u32, true)?
            else {
                return Ok(None);
            };
            let rows = descriptors
                .iter()
                .enumerate()
                .map(|(i, d)| (i as u32, d))
                .collect::<Vec<_>>();
            return Ok(
                matches!(array.publish(&rows, work)?, Publication::Ready).then_some((array, false))
            );
        }

        let mut rows = Vec::with_capacity(descriptors.len());
        for (i, descriptor) in descriptors.iter().enumerate() {
            let Some(cell) = heap.cell(descriptor)? else {
                return Ok(None);
            };
            rows.push((i as u32, cell));
        }
        let first = rows[0].1.clone();
        let tables = &first.complete.0;
        {
            let tables = tables.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(array) = exact(&tables, &rows) {
                return Ok(Some(lend(array, rows.len(), work)));
            }
        }

        // No allocator/heap budget lock inside the nomination. A concurrent
        // winner is reconciled before any ordinal is published here.
        let candidate = Self::new(device, heap.clone(), rows.len() as u32, true)?;
        let mut tables = tables.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(array) = exact(&tables, &rows) {
            drop(tables);
            drop(candidate);
            return Ok(Some(lend(array, rows.len(), work)));
        }
        let Some(array) = candidate else {
            return Ok(None);
        };
        array.commit(
            &mut array.0.cells.lock().unwrap_or_else(|p| p.into_inner()),
            rows,
            work,
        )?;
        tables.rotate_right(1);
        tables[0] = Arc::downgrade(&array.0);
        Ok(Some((array, false)))
    }
}

fn exact(tables: &[Weak<Array>; NOMINATIONS], rows: &[(u32, Arc<Cell>)]) -> Option<Arc<Array>> {
    tables.iter().filter_map(Weak::upgrade).find(|array| {
        if array.count as usize != rows.len() {
            return false;
        }
        let cells = array.cells.lock().unwrap_or_else(|p| p.into_inner());
        rows.iter()
            .all(|(i, row)| cells.get(*i).is_some_and(|old| Arc::ptr_eq(old, row)))
    })
}

fn lend(array: Arc<Array>, rows: usize, work: &mut Work) -> (GraphicsHeapArray, bool) {
    work.lent += rows as u64;
    work.complete_table_canonical_lends += 1;
    super::super::stats::array_generation_lent();
    (GraphicsHeapArray(array, Weak::new()), true)
}
