//! Bounded, timestamp-deduplicated parsing for incremental Kubernetes Pod logs.

use std::collections::VecDeque;

/// Maximum bytes buffered for a single incomplete log line before forcing a flush.
/// Prevents a sandbox from exhausting controller RAM with newline-free output.
pub(crate) const MAX_LOG_LINE_BYTES: usize = 64 * 1024;

/// Maximum bytes retained in the same-timestamp deduplication window.
const MAX_SEEN_AT_TS_BYTES: usize = 64 * 1024;

/// Resumable timestamp cursor used across both `follow=true` streams and one-shot `sync_logs()`.
#[derive(Default)]
pub(crate) struct LogCursor {
    next_stream_id: u64,
    last_writer_stream_id: u64,
    last_ts_nanos: Option<i128>,
    last_second_rfc3339: Option<String>,
    seen_at_last_ts: VecDeque<Vec<u8>>,
    seen_bytes: usize,
}

impl LogCursor {
    /// Allocate a unique stream identifier and snapshot `sinceTime` plus replay watermark.
    pub(crate) fn begin_stream(&mut self) -> (u64, Option<String>, Option<i128>) {
        self.next_stream_id = self.next_stream_id.saturating_add(1);
        (self.next_stream_id, self.since_time_param(), self.last_ts_nanos)
    }

    /// Return a percent-encoded RFC 3339 second timestamp suitable for Kubernetes `sinceTime`.
    pub(crate) fn since_time_param(&self) -> Option<String> {
        self.last_second_rfc3339.as_deref().map(|ts| ts.replace(':', "%3A"))
    }

    /// Inspect a parsed line (either `timestamps=true` prefixed or an untimestamped continuation)
    /// and return `Some((payload, pending_commit))` when it has not yet been emitted.
    ///
    /// Callers must call [`Self::commit`] only after durably writing the payload so a transient
    /// log-sink error does not silently advance the cursor past undelivered output.
    pub(crate) fn plan_line(
        &self,
        line: &[u8],
        is_continuation: bool,
        stream_id: u64,
        stream_watermark: Option<i128>,
    ) -> Option<(Vec<u8>, CursorCommit)> {
        if line.is_empty() {
            return None;
        }
        if is_continuation {
            return Some((line.to_vec(), CursorCommit::Continuation));
        }
        if let Some((ts_nanos, second_str, payload)) = split_rfc3339_prefix(line) {
            if let Some(prev) = self.last_ts_nanos {
                if ts_nanos < prev {
                    return None;
                }
                let in_replay_window =
                    stream_watermark.is_some_and(|wm| ts_nanos <= wm) || self.last_writer_stream_id != stream_id;
                if in_replay_window
                    && ts_nanos == prev
                    && self.seen_at_last_ts.iter().any(|seen| seen.as_slice() == payload)
                {
                    return None;
                }
            }
            let owned = payload.to_vec();
            return Some((
                owned.clone(),
                CursorCommit::Timestamped {
                    stream_id,
                    ts_nanos,
                    second_str,
                    payload: owned,
                },
            ));
        }
        // Fallback for servers that do not include RFC 3339 prefixes: emit without advancing timestamp.
        Some((line.to_vec(), CursorCommit::Continuation))
    }

    /// Record that a line returned by [`Self::plan_line`] was durably delivered.
    pub(crate) fn commit(&mut self, commit: CursorCommit) {
        let CursorCommit::Timestamped {
            stream_id,
            ts_nanos,
            second_str,
            payload,
        } = commit
        else {
            return;
        };
        match self.last_ts_nanos {
            Some(prev) if ts_nanos > prev => {
                self.last_writer_stream_id = stream_id;
                self.last_ts_nanos = Some(ts_nanos);
                self.last_second_rfc3339 = Some(second_str);
                self.seen_at_last_ts.clear();
                self.seen_bytes = 0;
                self.push_seen(payload);
            }
            Some(prev) if ts_nanos == prev => {
                self.last_writer_stream_id = stream_id;
                self.push_seen(payload);
            }
            None => {
                self.last_writer_stream_id = stream_id;
                self.last_ts_nanos = Some(ts_nanos);
                self.last_second_rfc3339 = Some(second_str);
                self.push_seen(payload);
            }
            Some(_) => {}
        }
    }

    fn push_seen(&mut self, payload: Vec<u8>) {
        if payload.len() > MAX_SEEN_AT_TS_BYTES {
            return;
        }
        while self.seen_bytes.saturating_add(payload.len()) > MAX_SEEN_AT_TS_BYTES {
            let Some(evicted) = self.seen_at_last_ts.pop_front() else {
                break;
            };
            self.seen_bytes = self.seen_bytes.saturating_sub(evicted.len());
        }
        self.seen_bytes = self.seen_bytes.saturating_add(payload.len());
        self.seen_at_last_ts.push_back(payload);
    }
}

pub(crate) enum CursorCommit {
    Continuation,
    Timestamped {
        stream_id: u64,
        ts_nanos: i128,
        second_str: String,
        payload: Vec<u8>,
    },
}

/// Incremental bounded line splitter that caps incomplete lines at [`MAX_LOG_LINE_BYTES`].
#[derive(Default)]
pub(crate) struct BoundedLineSplitter {
    buf: Vec<u8>,
    in_continuation: bool,
}

impl BoundedLineSplitter {
    /// Feed `chunk` and return each complete line or forced 64 KiB flush slice, paired with
    /// whether it is a continuation of a previously flushed oversized line.
    pub(crate) fn push(&mut self, mut chunk: &[u8]) -> Vec<(Vec<u8>, bool)> {
        let mut out = Vec::new();
        while !chunk.is_empty() {
            if let Some(nl) = chunk.iter().position(|&b| b == b'\n') {
                let take_len = nl + 1;
                if self.buf.len() + take_len <= MAX_LOG_LINE_BYTES {
                    self.buf.extend_from_slice(&chunk[..take_len]);
                    let line = std::mem::take(&mut self.buf);
                    let cont = self.in_continuation;
                    self.in_continuation = false;
                    out.push((line, cont));
                    chunk = &chunk[take_len..];
                } else {
                    let room = MAX_LOG_LINE_BYTES.saturating_sub(self.buf.len());
                    self.buf.extend_from_slice(&chunk[..room]);
                    let slice = std::mem::take(&mut self.buf);
                    let cont = self.in_continuation;
                    self.in_continuation = true;
                    out.push((slice, cont));
                    chunk = &chunk[room..];
                }
            } else {
                let room = MAX_LOG_LINE_BYTES.saturating_sub(self.buf.len());
                if chunk.len() < room {
                    self.buf.extend_from_slice(chunk);
                    break;
                }
                self.buf.extend_from_slice(&chunk[..room]);
                let slice = std::mem::take(&mut self.buf);
                let cont = self.in_continuation;
                self.in_continuation = true;
                out.push((slice, cont));
                chunk = &chunk[room..];
            }
        }
        out
    }

    /// Flush any trailing unterminated bytes at EOF.
    pub(crate) fn finish(&mut self) -> Option<(Vec<u8>, bool)> {
        if self.buf.is_empty() {
            self.in_continuation = false;
            return None;
        }
        let tail = std::mem::take(&mut self.buf);
        let cont = self.in_continuation;
        self.in_continuation = false;
        Some((tail, cont))
    }
}

/// Parse a Kubernetes `timestamps=true` prefix (`YYYY-MM-DDTHH:MM:SS[.frac](Z|±HH:MM) <payload>`)
/// into `(unix_utc_nanos, canonical_utc_second_rfc3339, payload)`.
pub(crate) fn split_rfc3339_prefix(line: &[u8]) -> Option<(i128, String, &[u8])> {
    let space = line.iter().position(|&b| b == b' ')?;
    if !(20..=40).contains(&space) {
        return None;
    }
    let ts = &line[..space];
    if ts[4] != b'-' || ts[7] != b'-' || !matches!(ts[10], b'T' | b't') || ts[13] != b':' || ts[16] != b':' {
        return None;
    }
    let year = i32::try_from(parse_digits(&ts[0..4])?).ok()?;
    let month = u8::try_from(parse_digits(&ts[5..7])?).ok()?;
    let day = u8::try_from(parse_digits(&ts[8..10])?).ok()?;
    let hour = u8::try_from(parse_digits(&ts[11..13])?).ok()?;
    let minute = u8::try_from(parse_digits(&ts[14..16])?).ok()?;
    let second = u8::try_from(parse_digits(&ts[17..19])?).ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }

    let mut idx = 19usize;
    let mut nanos: u32 = 0;
    if ts.get(idx) == Some(&b'.') {
        idx += 1;
        let frac_start = idx;
        while idx < ts.len() && ts[idx].is_ascii_digit() {
            idx += 1;
        }
        let frac_len = idx - frac_start;
        if frac_len == 0 {
            return None;
        }
        let mut scale: u32 = 100_000_000;
        for &b in &ts[frac_start..frac_start + frac_len.min(9)] {
            nanos += u32::from(b - b'0') * scale;
            scale /= 10;
        }
    }

    let offset_secs: i64 = match ts.get(idx).copied()? {
        b'Z' | b'z' if idx + 1 == ts.len() => 0,
        sign @ (b'+' | b'-') if idx + 6 == ts.len() && ts[idx + 3] == b':' => {
            let oh = parse_digits(&ts[idx + 1..idx + 3])?;
            let om = parse_digits(&ts[idx + 4..idx + 6])?;
            if oh > 23 || om > 59 {
                return None;
            }
            let total = i64::from(oh * 3600 + om * 60);
            if sign == b'+' {
                total
            } else {
                -total
            }
        }
        _ => return None,
    };

    let month_enum = time::Month::try_from(month).ok()?;
    let date = time::Date::from_calendar_date(year, month_enum, day).ok()?;
    let tod = time::Time::from_hms_nano(hour, minute, second, nanos).ok()?;
    let utc_secs = date.midnight().assume_utc().unix_timestamp()
        + i64::from(tod.hour()) * 3600
        + i64::from(tod.minute()) * 60
        + i64::from(tod.second())
        - offset_secs;
    let utc_dt = time::OffsetDateTime::from_unix_timestamp(utc_secs).ok()?;
    let second_str = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        utc_dt.year(),
        u8::from(utc_dt.month()),
        utc_dt.day(),
        utc_dt.hour(),
        utc_dt.minute(),
        utc_dt.second(),
    );
    let total_nanos = i128::from(utc_secs) * 1_000_000_000 + i128::from(nanos);
    Some((total_nanos, second_str, &line[space + 1..]))
}

fn parse_digits(bytes: &[u8]) -> Option<u32> {
    let mut val: u32 = 0;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        val = val.checked_mul(10)?.checked_add(u32::from(b - b'0'))?;
    }
    Some(val)
}
