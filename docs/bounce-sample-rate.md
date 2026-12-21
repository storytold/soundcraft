# Bounce Mix delivery sample rate

The Bounce Mix dialog starts at the session sample rate. Pick a preset or a custom rate
from 8,000 to 768,000 Hz for a delivery file without changing the session or plug-ins.

The `file.bounce_mix` command accepts the optional integer `sample_rate` in Hz and
reports the delivered rate and frame count. Omitting it, or specifying the session
rate, keeps the normal streaming path. For a different rate, the session-rate mix is
rendered and optionally folded first. The result is converted before normalization
and before the output-rate loudness and true-peak measurements. WAV time references
are expressed in samples at the delivery rate.

Conversion streams fixed-size render blocks through the shared resampler. When
normalization is selected, a first converted pass measures the peak and a second
converted pass applies the resulting gain. The normal four-hour range limit and
the chosen format’s file-size limits still apply. Cancel stops the job without
publishing a partial delivery.
