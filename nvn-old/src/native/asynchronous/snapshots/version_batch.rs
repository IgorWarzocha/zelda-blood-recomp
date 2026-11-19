//! Same-epoch alias geometry is shared by native, texture and canonical indexes.
use super::Error;
use crate::native::virtual_pool::Span;

type Update = (u64, u64, u64);

pub(super) fn apply(
    aliases: &[Span],
    epoch: u64,
    mut write: impl FnMut(u64, &[Update]) -> Result<(), Error>,
) -> Result<(), Error> {
    if let [alias] = aliases {
        return if alias.size == 0 {
            Ok(())
        } else {
            let end = alias
                .offset
                .checked_add(alias.size)
                .ok_or(Error::Argument)?;
            write(alias.serial, &[(alias.offset, end, epoch)])
        };
    }
    let mut ranges = aliases
        .iter()
        .filter(|alias| alias.size != 0)
        .map(|alias| {
            let end = alias
                .offset
                .checked_add(alias.size)
                .ok_or(Error::Argument)?;
            Ok((alias.serial, alias.offset, end))
        })
        .collect::<Result<Vec<_>, Error>>()?;
    if ranges.windows(2).any(|pair| pair[0] > pair[1]) {
        ranges.sort_unstable();
    }
    let mut updates: Vec<Update> = Vec::new();
    let mut at = 0;
    while at < ranges.len() {
        let serial = ranges[at].0;
        updates.clear();
        while at < ranges.len() && ranges[at].0 == serial {
            let (_, start, end) = ranges[at];
            if let Some(last) = updates.last_mut().filter(|last| start <= last.1) {
                last.1 = last.1.max(end);
            } else {
                updates.push((start, end, epoch));
            }
            at += 1;
        }
        write(serial, &updates)?;
    }
    Ok(())
}
