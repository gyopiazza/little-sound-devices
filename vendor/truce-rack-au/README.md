# truce-rack-au 1.1.5, patched

Unmodified copy of [truce-rack-au](https://github.com/truce-audio/truce-rack) 1.1.5
(MIT OR Apache-2.0) except for `AuPlugin::audio_unit` and its return type, which give the host the
`AudioUnit` it needs to show Apple's standard parameter view for plugins without a window of their own.

Remove this folder and its `[patch.crates-io]` entry once upstream offers the same.
