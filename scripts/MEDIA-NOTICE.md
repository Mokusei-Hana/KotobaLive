# KotobaLive Local Media · Windows x64

This optional runtime contains separate FFmpeg and FFprobe command-line programs
and the dynamically loaded libmpv client library. These projects belong to their
respective authors. Their licenses are separate from KotobaLive’s MIT license.
The runtime is replaceable. You may modify and debug the libraries in accordance
with their licenses.

- FFmpeg and FFprobe © FFmpeg developers, LGPL v2.1 or later. Built from
  [FFmpeg 09108af8f](https://github.com/FFmpeg/FFmpeg/tree/09108af8f40dcf63a8ce8a0cba87c1a65a7c0931)
  without GPL or nonfree options. See COPYING.LGPLv2.1 and LICENSE.md.
- libmpv © mpv, MPlayer and mplayer2 contributors. See Copyright, LICENSE.LGPL
  and LICENSE.GPL. The unmodified x64 DLL comes from the
  [zhongfly LGPL build](https://github.com/zhongfly/mpv-winbuild/releases/tag/2026-12-12-55de5f1627)
  of [mpv 55de5f1627](https://github.com/mpv-player/mpv/tree/55de5f1627c4a1b308fb08d420a34d09798a34ec).
  [Build record and dependencies](https://github.com/zhongfly/mpv-winbuild/actions/runs/48971718010).

The matching `-source.tar` attachment on the same
[KotobaLive-Resources release](https://github.com/Mokusei-Hana/KotobaLive-Resources/releases?q=pack-media-v)
contains the FFmpeg and mpv sources, upstream build recipes and patches, and
the commands for rebuilding the CLI tools and packaging this runtime.
