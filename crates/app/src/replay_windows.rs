use core_types::{Config, ProcessedSignalBlock, SignalFlag};
use plugins::live::{
    SignalStream, WindowData, WindowFrame, WindowInput, WindowIssue, WindowReason, WindowRequest,
    MAX_WINDOW_SAMPLES,
};
use std::collections::BTreeMap;

pub fn input(
    config: &Config,
    request: WindowRequest,
    recorded: &[String],
) -> Result<WindowInput, String> {
    if !request.valid() {
        return Err("Некорректный запрос каналов или представлений".into());
    }
    for id in &request.channel_ids {
        if !recorded.contains(id) {
            return Err(format!("В записи нет канала {id}"));
        }
    }
    let window_samples = config.processing.window_samples;
    let hop_samples = config.processing.hop_samples;
    if !(1..=MAX_WINDOW_SAMPLES).contains(&window_samples)
        || !(1..=window_samples).contains(&hop_samples)
    {
        return Err(format!(
            "IPC 2 не поддерживает окно {window_samples} отсчётов с шагом {hop_samples}"
        ));
    }
    Ok(WindowInput {
        units: vec![config.source.units.clone(); request.channel_ids.len()],
        request,
        sample_rate_hz: config.source.sample_rate_hz,
        window_samples,
        hop_samples,
        dsp_version: processing::DSP_ALGORITHM_VERSION,
        windowing_version: processing::windows::WINDOWING_ALGORITHM_VERSION,
    })
}

struct Point {
    raw: f64,
    filtered: Option<f64>,
    segment: u64,
    sequence: u64,
    issue: Option<WindowReason>,
}

#[derive(Default)]
struct Channel {
    samples: BTreeMap<u64, Point>,
    // Source sequence numbers belong to a channel. Bind each to the common grid.
    anchor: Option<(u64, u64)>,
}

pub struct Windows {
    input: WindowInput,
    origin: u64,
    period: f64,
    channels: Vec<Channel>,
    next: u64,
    through: Option<u64>,
    drops: u64,
    retain_empty: bool,
}

impl Windows {
    pub fn new(input: WindowInput, origin: u64) -> Self {
        Self {
            origin,
            period: 1e9 / input.sample_rate_hz,
            channels: (0..input.request.channel_ids.len())
                .map(|_| Channel::default())
                .collect(),
            input,
            next: 0,
            through: None,
            drops: 0,
            retain_empty: false,
        }
    }

    /// Full-session analysis records every candidate, even across a long gap.
    pub fn new_complete(input: WindowInput, origin: u64) -> Self {
        let mut windows = Self::new(input, origin);
        windows.retain_empty = true;
        windows
    }

    pub fn push(
        &mut self,
        block: &ProcessedSignalBlock,
        drops: u64,
        output: &mut impl FnMut(WindowFrame),
    ) {
        use WindowReason::*;
        if self.through.is_none() {
            let first = ((block.started_at.saturating_sub(self.origin) as f64) / self.period)
                .round() as u64;
            let hop = self.input.hop_samples as u64;
            self.next = first.div_ceil(hop) * hop;
        }
        if self.drops != drops {
            for channel in &mut self.channels {
                channel.samples.clear();
                channel.anchor = None;
            }
            self.drops = drops;
        }
        let wants_filtered = self.input.request.streams.contains(&SignalStream::Filtered);
        for (requested, id) in self.input.request.channel_ids.iter().enumerate() {
            let Some(index) = block
                .raw_channels
                .iter()
                .position(|channel| &channel.id == id)
            else {
                continue;
            };
            let channel = &mut self.channels[requested];
            for (i, sample) in block.raw_channels[index].samples.iter().enumerate() {
                let position =
                    (sample.timestamp_ns.saturating_sub(self.origin) as f64) / self.period;
                let observed = position.round() as u64;
                let metadata = block.sample_metadata.get(index).and_then(|row| row.get(i));
                let filtered = block
                    .filtered_channels
                    .get(index)
                    .filter(|channel| channel.id == *id)
                    .and_then(|row| row.samples.get(i).copied().flatten());
                let segment = metadata.map_or(0, |m| m.segment_id);
                let mut issue = match metadata {
                    None => Some(InvalidSample),
                    Some(m)
                        if m.flags.iter().chain(&sample.flags).any(|flag| {
                            matches!(
                                flag,
                                SignalFlag::InvalidPacket
                                    | SignalFlag::Saturation
                                    | SignalFlag::Outlier
                            )
                        }) || !sample.value.is_finite()
                            || m.artifact_rejected =>
                    {
                        Some(InvalidSample)
                    }
                    Some(m)
                        if m.flags.iter().chain(&sample.flags).any(|flag| {
                            matches!(flag, SignalFlag::LostSample | SignalFlag::Disconnected)
                        }) =>
                    {
                        Some(SegmentBreak)
                    }
                    Some(m)
                        if m.flags.contains(&SignalFlag::LowQuality)
                            || sample.flags.contains(&SignalFlag::LowQuality) =>
                    {
                        Some(LowQuality)
                    }
                    Some(m) if wants_filtered && m.filter_warmup => Some(FilterWarmup),
                    Some(m)
                        if (!m.sample_valid && !m.filter_warmup)
                            || (wants_filtered && !filtered.is_some_and(f64::is_finite)) =>
                    {
                        Some(InvalidSample)
                    }
                    _ => None,
                };
                let (base_sequence, base_slot) =
                    *channel.anchor.get_or_insert((sample.sequence, observed));
                let expected = sample
                    .sequence
                    .checked_sub(base_sequence)
                    .and_then(|delta| base_slot.checked_add(delta));
                let slot = if let Some(expected) =
                    expected.filter(|&slot| (slot as f64 - position).abs() <= 0.51)
                {
                    expected
                } else {
                    issue.get_or_insert(TimestampMismatch);
                    channel.anchor = Some((sample.sequence, observed));
                    observed
                };
                if slot >= self.next {
                    let point = channel.samples.entry(slot).or_insert(Point {
                        raw: sample.value,
                        filtered,
                        segment,
                        sequence: sample.sequence,
                        issue,
                    });
                    if point.sequence != sample.sequence {
                        point.issue = Some(TimestampMismatch);
                    }
                }
            }
        }
        // A missing requested channel must not stop the progression of recording time.
        if let Some(timestamp) = block
            .raw_channels
            .iter()
            .filter_map(|channel| channel.samples.last())
            .map(|sample| sample.timestamp_ns)
            .max()
        {
            let slot = (timestamp.saturating_sub(self.origin) as f64 / self.period).round() as u64;
            self.through = Some(self.through.map_or(slot, |last| last.max(slot)));
        }
        // Leave one grid position for timestamp jitter at the end of a block.
        if let Some(through) = self.through {
            self.emit_full(through, output);
        }
    }

    fn emit_full(&mut self, exclusive: u64, output: &mut impl FnMut(WindowFrame)) {
        let size = self.input.window_samples as u64;
        let hop = self.input.hop_samples as u64;
        while self.next.saturating_add(size) <= exclusive {
            output(self.window(false));
            self.next += hop;
            for channel in &mut self.channels {
                channel.samples = channel.samples.split_off(&self.next);
            }
            // A long section with no samples is one discontinuity. Advance
            // along the same grid without iterating through empty time.
            let occupied = self
                .channels
                .iter()
                .filter_map(|channel| channel.samples.first_key_value().map(|(&slot, _)| slot))
                .min();
            let empty = occupied
                .unwrap_or(exclusive)
                .saturating_sub(self.next)
                .saturating_sub(size)
                / hop;
            if !self.retain_empty {
                self.next += empty * hop;
            }
        }
    }

    pub fn finish(&mut self, mut output: impl FnMut(WindowFrame)) {
        if let Some(through) = self.through {
            self.emit_full(through.saturating_add(1), &mut output);
            if self.next <= through {
                output(self.window(true));
            }
            self.through = None;
        }
    }

    fn window(&self, tail: bool) -> WindowFrame {
        use WindowReason::*;
        let end = self.next + self.input.window_samples as u64 - 1;
        let mut issues = Vec::new();
        let mut segment_ids = Vec::new();
        let mut raw = self
            .input
            .request
            .streams
            .contains(&SignalStream::Raw)
            .then(Vec::new);
        let mut filtered = self
            .input
            .request
            .streams
            .contains(&SignalStream::Filtered)
            .then(Vec::new);
        for (id, channel) in self.input.request.channel_ids.iter().zip(&self.channels) {
            let mut add = |reason| {
                if !issues
                    .iter()
                    .any(|issue: &WindowIssue| issue.channel_id == *id && issue.reason == reason)
                {
                    issues.push(WindowIssue {
                        channel_id: id.clone(),
                        reason,
                    });
                }
            };
            let mut segment = None;
            let mut previous = None;
            let mut raw_row = Vec::new();
            let mut filtered_row = Vec::new();
            for slot in self.next..=end {
                let Some(point) = channel.samples.get(&slot) else {
                    add(if tail && self.through.is_some_and(|last| slot > last) {
                        InsufficientData
                    } else {
                        MissingSample
                    });
                    continue;
                };
                if let Some(issue) = point.issue {
                    add(issue);
                }
                if *segment.get_or_insert(point.segment) != point.segment
                    || previous
                        .is_some_and(|previous: u64| previous.saturating_add(1) != point.sequence)
                {
                    add(SegmentBreak);
                }
                previous = Some(point.sequence);
                if raw.is_some() {
                    raw_row.push(point.raw);
                }
                if let Some(value) = point.filtered.filter(|_| filtered.is_some()) {
                    filtered_row.push(value);
                }
            }
            if let Some(rows) = &mut raw {
                rows.push(raw_row);
            }
            if let Some(rows) = &mut filtered {
                rows.push(filtered_row);
            }
            if let Some(segment) = segment {
                segment_ids.push(segment);
            }
        }
        let ns = |slot| (slot as f64 * self.period).round() as u64;
        WindowFrame {
            frame: self.next / self.input.hop_samples as u64 + 1,
            start_ns: ns(self.next),
            end_ns: ns(end),
            data: if issues.is_empty() {
                WindowData::Signal {
                    segment_ids,
                    raw,
                    filtered,
                }
            } else {
                WindowData::Rejected(issues)
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::{
        ChannelSamples, FilteredChannel, ProcessedSampleMetadata, Sample, SignalQuality,
    };

    fn builder(streams: Vec<SignalStream>) -> Windows {
        let config = Config {
            source: core_types::SourceConfig {
                sample_rate_hz: 250.,
                ..Default::default()
            },
            processing: core_types::ProcessingConfig {
                window_samples: 4,
                hop_samples: 2,
                ..Default::default()
            },
            ..Default::default()
        };
        let ids = vec!["A0".into(), "A2".into()];
        let request = WindowRequest {
            streams,
            channel_ids: ids.clone(),
        };
        Windows::new(input(&config, request, &ids).expect("input"), 0)
    }

    fn block(first: u64, count: u64) -> ProcessedSignalBlock {
        let ids = ["A0", "A2"];
        ProcessedSignalBlock {
            sequence: first,
            started_at: first * 4_000_000,
            sample_rate_hz: 250.,
            raw_channels: ids
                .iter()
                .enumerate()
                .map(|(channel, id)| ChannelSamples {
                    id: (*id).into(),
                    device: "test".into(),
                    samples: (first..first + count)
                        .map(|i| Sample {
                            sequence: i,
                            timestamp_ns: i * 4_000_000,
                            value: (i + channel as u64 * 100) as f64,
                            flags: vec![],
                        })
                        .collect(),
                })
                .collect(),
            filtered_channels: ids
                .iter()
                .enumerate()
                .map(|(channel, id)| FilteredChannel {
                    id: (*id).into(),
                    samples: (first..first + count)
                        .map(|i| Some((i + channel as u64 * 100) as f64 / 2.))
                        .collect(),
                })
                .collect(),
            sample_metadata: vec![
                vec![
                    ProcessedSampleMetadata {
                        segment_id: 0,
                        sample_valid: true,
                        filter_warmup: false,
                        artifact_rejected: false,
                        flags: vec![]
                    };
                    count as usize
                ];
                2
            ],
            channel_quality: vec![SignalQuality::Good; 2],
            spectrum: None,
            band_power: None,
            flags: vec![],
            lost_samples: 0,
            invalid_samples: 0,
            outliers: 0,
            skew_ms: None,
        }
    }

    #[test]
    fn window_grid_and_matrix_do_not_depend_on_block_size() {
        for streams in [
            vec![SignalStream::Raw],
            vec![SignalStream::Filtered],
            vec![SignalStream::Raw, SignalStream::Filtered],
        ] {
            let build = |chunk: u64| {
                let mut builder = builder(streams.clone());
                let mut frames = Vec::new();
                for first in (0..10).step_by(chunk as usize) {
                    builder.push(&block(first, chunk.min(10 - first)), 0, &mut |frame| {
                        frames.push(frame)
                    });
                }
                builder.finish(|frame| frames.push(frame));
                frames
            };
            let expected = build(10);
            assert_eq!(expected.len(), 5);
            for chunk in [1, 2, 3, 5] {
                assert_eq!(format!("{:?}", build(chunk)), format!("{expected:?}"));
            }
            let WindowData::Signal { raw, filtered, .. } = &expected[0].data else {
                panic!("expected signal")
            };
            assert_eq!(expected[0].start_ns, 0);
            assert_eq!(expected[0].end_ns, 12_000_000);
            assert_eq!(
                raw.as_ref().map(|rows| &rows[1][..]),
                streams
                    .contains(&SignalStream::Raw)
                    .then_some(&[100., 101., 102., 103.][..])
            );
            assert_eq!(
                filtered.as_ref().map(|rows| &rows[1][..]),
                streams
                    .contains(&SignalStream::Filtered)
                    .then_some(&[50., 50.5, 51., 51.5][..])
            );
            let WindowData::Rejected(issues) = &expected[4].data else {
                panic!("expected incomplete tail")
            };
            assert!(issues
                .iter()
                .all(|issue| issue.reason == WindowReason::InsufficientData));
        }
    }

    #[test]
    fn rejected_channel_reports_integrity_and_quality_without_substitution() {
        use WindowReason::*;
        for (reason, mutate) in [
            (
                MissingSample,
                (|b: &mut ProcessedSignalBlock| {
                    b.raw_channels[1].samples.remove(1);
                    b.filtered_channels[1].samples.remove(1);
                    b.sample_metadata[1].remove(1);
                }) as fn(&mut ProcessedSignalBlock),
            ),
            (TimestampMismatch, |b| {
                b.raw_channels[1].samples[1].timestamp_ns += 2_500_000
            }),
            (SegmentBreak, |b| b.sample_metadata[1][2].segment_id = 1),
            (LowQuality, |b| {
                b.sample_metadata[1][2].flags.push(SignalFlag::LowQuality)
            }),
            (InvalidSample, |b| {
                b.raw_channels[1].samples[2].value = f64::NAN
            }),
            (FilterWarmup, |b| {
                b.sample_metadata[1][2].filter_warmup = true;
                b.sample_metadata[1][2].sample_valid = false;
                b.filtered_channels[1].samples[2] = None;
            }),
        ] {
            let mut input = block(0, 5);
            mutate(&mut input);
            let mut windows = builder(vec![SignalStream::Raw, SignalStream::Filtered]);
            windows.push(&input, 0, &mut |frame| {
                let WindowData::Rejected(issues) = frame.data else {
                    panic!("expected {reason:?}");
                };
                assert!(issues
                    .iter()
                    .any(|issue| issue.channel_id == "A2" && issue.reason == reason));
                assert!(issues.iter().all(|issue| issue.channel_id == "A2"));
            });
            if reason == FilterWarmup {
                builder(vec![SignalStream::Raw]).push(&input, 0, &mut |frame| {
                    assert!(matches!(frame.data, WindowData::Signal { .. }))
                });
            }
        }
    }

    #[test]
    fn shared_delivery_loss_discards_prefix_without_gluing() {
        let mut windows = builder(vec![SignalStream::Raw]);
        windows.push(&block(0, 2), 0, &mut |_| panic!("incomplete"));
        let mut output = Vec::new();
        windows.push(&block(2, 5), 1, &mut |frame| output.push(frame));
        assert!(matches!(output[0].data, WindowData::Rejected(_)));
        assert!(matches!(output[1].data, WindowData::Signal { .. }));
    }
}
