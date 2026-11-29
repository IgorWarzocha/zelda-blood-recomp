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
    ) -> Result<Option<(Self, bool)>, Error> {
        if let [single] = descriptors {
            let Some(cell) = heap.cell(single)? else {
                return Ok(None);
            };
            return Ok(Some((Self::singleton(device, cell)?, true)));
        }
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
            return Ok(matches!(
                array.publish_fresh(&rows, &mut None)?,
                Publication::Ready
            )
            .then_some((array, false)));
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
                return Ok(Some(lend(array)));
            }
        }

        let candidate = Self::new(device, heap.clone(), rows.len() as u32, true)?;
        let mut tables = tables.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(array) = exact(&tables, &rows) {
            drop(tables);
            drop(candidate);
            return Ok(Some(lend(array)));
        }
        let Some(array) = candidate else {
            return Ok(None);
        };
        let table = array.table();
        array.upload_runs(table, &rows)?;
        let added = table
            .cells
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert_fresh(rows);
        if added != 0 {
            table.metadata.fetch_add(added as u64, Ordering::Relaxed);
        }
        tables.rotate_right(1);
        tables[0] = Arc::downgrade(table);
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

fn lend(array: Arc<Array>) -> (GraphicsHeapArray, bool) {
    (GraphicsHeapArray(ArrayOwner::Table(array), Weak::new()), true)
}
