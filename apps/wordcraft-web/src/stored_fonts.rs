//! Scan the browser font store in key order, loading values one at a time.

/// Read bounded pages from the beginning or strictly after the last key of the prior page.
/// A page error stops enumeration. Report a value error and continue with the remaining keys.
pub(crate) async fn scan<K, E>(
    batch_size: usize,
    mut page: impl AsyncFnMut(Option<&K>) -> Result<Vec<K>, E>,
    mut read: impl AsyncFnMut(&K) -> Result<(), E>,
    mut skipped: impl FnMut(usize, usize, E),
) -> Result<(), E> {
    let mut last_key = None;
    let mut page_index = 0usize;
    loop {
        let mut keys = page(last_key.as_ref()).await?;
        for (index, key) in keys.iter().enumerate() {
            if let Err(error) = read(key).await {
                skipped(page_index, index, error);
            }
        }
        if keys.len() < batch_size {
            return Ok(());
        }
        last_key = keys.pop();
        page_index = page_index.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::scan;
    use std::{
        future::Future,
        pin::pin,
        task::{Context, Poll, Waker},
    };

    #[test]
    fn failed_read_and_skipped_boundary_key_do_not_stop_the_scan() {
        let mut page_starts = Vec::new();
        let mut reads = Vec::new();
        let mut installed = Vec::new();
        let mut failures = Vec::new();
        {
            let mut load = pin!(scan(
                4,
                async |after: Option<&i32>| {
                    page_starts.push(after.copied());
                    match after {
                        None => Ok(vec![1, 2, 3, 4]),
                        Some(4) => Ok(vec![5]),
                        _ => Err("unexpected page start"),
                    }
                },
                async |&key| {
                    reads.push(key);
                    match key {
                        2 => Err("request aborted"),
                        4 => Ok(()), // A non-string key needs no IndexedDB value read.
                        valid => {
                            installed.push(valid);
                            Ok(())
                        }
                    }
                },
                |page, index, reason| failures.push((page, index, reason)),
            ));
            assert_eq!(load.as_mut().poll(&mut Context::from_waker(Waker::noop())), Poll::Ready(Ok(())));
        }
        assert_eq!(page_starts, [None, Some(4)]);
        assert_eq!(reads, [1, 2, 3, 4, 5]);
        assert_eq!(installed, [1, 3, 5]);
        assert_eq!(failures, [(0, 1, "request aborted")]);
    }
}
