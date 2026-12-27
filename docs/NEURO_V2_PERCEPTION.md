# NEURO V2.0 perception and profiling

The existing native capture path supplies screen pixels and Windows UI Automation supplies structured controls. This increment profiles each observation in four stages: capture, accessibility, image preprocessing, and encoding. The desktop agent retains one previous thumbnail per task, bound to the window, process, and monitor. A foreground switch starts a fresh comparison. The capture gate allows only one observation at a time, including when a caller abandons a blocking native capture. Permission and observation pause are checked again before the result is consumed.

The Performance page reports the latest stage timing. A foreground fixture can also export a latency sample set. Close other foreground test apps before running this on Windows, and leave the fixture focused during measurement. Only timings are exported.

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\skydive-perception-fixture.ps1 -Report ..\build\v2-perception.json
```

This fixture measures the native capture path in a debug test process. It does not exercise OCR, model response time, native input dispatch, or task completion. These stages need separate measurements on the packaged app before comparing the complete pipeline with the first-action targets.

NVIDIA's Live VLM WebUI uses a streaming client and supports separate inference backends. NVIDIA's Nemotron 3.5 Super VL reference documents image-bearing requests and server-sent events for output. It does not document a persistent live video input session for the hosted chat endpoint. A future VLM route can therefore reuse an application-side visual session while sending selected observations in distinct requests. Images would require separate cloud-processing consent from the existing text-only command.

- [NVIDIA Live VLM WebUI](https://github.com/nvidia-ai-iot/live-vlm-webui)
- [NVIDIA Nemotron 3.5 Super VL API reference](https://build.nvidia.com/nvidia/nemotron-3.5-super-vl-120b-a12b/apireference)

The current acquisition path still captures on demand. Continuous DXGI or Windows Graphics Capture, dirty-region capture, GPU preprocessing, cloud visual planning, and live game benchmarks remain open.
