# Stateless V4L2 capture pool

The capture pool is the pinned buffers (`max_dec_pic_buffering + 1` plus the driver minimum) plus one buffer per request that can be in flight. The in flight bound is `max_num_reorder + 1` from the stream's SPS, so it comes from the stream and not from a board. The queue depth at run time is the measured decode time over the frame duration, rounded up, bounded by that many buffers.

## Sweep on a Raspberry Pi 5

Driver `rpi_hevc_dec`, native output. E is the number of capture buffers beyond the pinned ones. Five interleaved rounds per E, E=6 run twice per round for the A/A spread. Streams are synthetic x265 re-encodes of a screen recording at 30 fps (bframes 4, ref 4, weighted prediction off): a is 3840x1604 Main10, b is 1920x1080 Main. `max_dec_pic_buffering` is 5, `max_num_reorder` is 2. No dropped, queue, EAGAIN or error lines.

Median fps, with min to max in brackets.

| E | a, 3840x1604 | b, 1080p |
|---|---|---|
| 0 | 176.01 (175.42 to 176.32) | 590.84 (589.10 to 592.59) |
| 1 | 175.08 (174.92 to 175.54) | 590.84 (589.10 to 592.30) |
| 2 | 175.11 (174.92 to 176.01) | 590.55 (588.52 to 593.18) |
| 3 | 176.29 (174.80 to 176.64) | 589.39 (587.95 to 591.72) |
| 4 | 176.20 (174.73 to 176.42) | 589.68 (587.95 to 591.12) |
| 5 | 175.29 (174.37 to 175.54) | 589.68 (587.37 to 590.55) |
| 6 (10 runs) | 174.70 (174.06 to 175.32) | 588.81 (586.51 to 591.72) |

Run to run spread is about 1.5 fps on a and 4 fps on b. Every E from 0 to 6 is within it, so throughput does not limit the choice on this board: both streams decode 6 to 20 times faster than real time. The sweep only shows that any value from 0 to 6 is safe here.

The chosen value is `max_num_reorder + 1`, which is 3 for these streams. It is the number of pictures the decoder can hold in flight before the first one is output, and it is what the queue depth logic can use at most. Confirmation at E=3 on the same board: a 176.57 and 176.55 fps, b 586.80 and 587.66 fps, against 176.01 and 590.84 at E=0.
