"""Local HTTP worker wrapping VieNeu-TTS + FFmpeg Studio FX & SRT for VieNeu Studio."""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import traceback
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HOST = os.environ.get("VIENEU_HOST", "127.0.0.1")
PORT = int(os.environ.get("VIENEU_PORT", "18765"))

if sys.platform == "darwin":
    brew_lib = "/opt/homebrew/lib"
    cur_dyld = os.environ.get("DYLD_LIBRARY_PATH", "")
    if brew_lib not in cur_dyld:
        os.environ["DYLD_LIBRARY_PATH"] = f"{brew_lib}:{cur_dyld}" if cur_dyld else brew_lib
    espeak_lib = "/opt/homebrew/lib/libespeak-ng.dylib"
    if os.path.exists(espeak_lib) and not os.environ.get("PHONEMIZER_ESPEAK_LIBRARY"):
        os.environ["PHONEMIZER_ESPEAK_LIBRARY"] = espeak_lib

print("[vieneu-worker] Loading VieNeu-TTS model...", flush=True)
t_load = time.time()
from vieneu import Vieneu  # noqa: E402

tts = Vieneu()
print(f"[vieneu-worker] Model loaded in {time.time() - t_load:.2f}s", flush=True)

PRESET_VOICES: list[dict[str, str]] = []
try:
    for item in tts.list_preset_voices() or []:
        if isinstance(item, (list, tuple)) and len(item) >= 2:
            PRESET_VOICES.append({"desc": str(item[0]), "id": str(item[1])})
        else:
            PRESET_VOICES.append({"desc": str(item), "id": str(item)})
except Exception as exc:
    print(f"[vieneu-worker] Warning: list_preset_voices failed: {exc}", flush=True)

print(f"[vieneu-worker] Ready on http://{HOST}:{PORT} ({len(PRESET_VOICES)} preset voices)", flush=True)


def _find_bin(name: str) -> str | None:
    found = shutil.which(name)
    if found:
        return found
    for prefix in ("/opt/homebrew/bin", "/usr/local/bin"):
        cand = os.path.join(prefix, name)
        if os.path.exists(cand):
            return cand
    return None


def _ensure_wav(input_path: str) -> tuple[str, str | None]:
    """Convert non-WAV reference audio (.m4a, .mp3, .aac, .mp4...) to PCM WAV."""
    ext = Path(input_path).suffix.lower()
    if ext == ".wav":
        return input_path, None

    fd, tmp_wav = tempfile.mkstemp(prefix="vieneu_ref_", suffix=".wav")
    os.close(fd)

    if sys.platform == "darwin" and shutil.which("afconvert"):
        proc = subprocess.run(
            ["afconvert", "-f", "WAVE", "-d", "LEI16@24000", "-c", "1", input_path, tmp_wav],
            capture_output=True,
            text=True,
        )
        if proc.returncode == 0 and os.path.exists(tmp_wav) and os.path.getsize(tmp_wav) > 100:
            return tmp_wav, tmp_wav

    ffmpeg = _find_bin("ffmpeg")
    if ffmpeg:
        proc = subprocess.run(
            [ffmpeg, "-y", "-i", input_path, "-ac", "1", "-ar", "24000", "-c:a", "pcm_s16le", tmp_wav],
            capture_output=True,
            text=True,
        )
        if proc.returncode == 0 and os.path.exists(tmp_wav) and os.path.getsize(tmp_wav) > 100:
            return tmp_wav, tmp_wav

    try:
        os.remove(tmp_wav)
    except OSError:
        pass
    raise RuntimeError(f"Không chuyển đổi được định dạng {ext} sang WAV (cần afconvert hoặc ffmpeg).")


def _probe_duration(path: str) -> float:
    ffprobe = _find_bin("ffprobe")
    if ffprobe:
        try:
            out = subprocess.check_output(
                [
                    ffprobe,
                    "-v",
                    "error",
                    "-show_entries",
                    "format=duration",
                    "-of",
                    "default=noprint_wrappers=1:nokey=1",
                    path,
                ],
                text=True,
                timeout=10,
            ).strip()
            return max(0.5, float(out))
        except Exception:
            pass
    # Fallback estimate from WAV file size (24kHz 16-bit mono = 48000 B/s)
    try:
        return max(0.5, os.path.getsize(path) / 48000.0)
    except OSError:
        return 3.0


def _process_audio_fx(
    raw_wav: str,
    out_wav: str,
    speed: float,
    trim_silence: bool,
    studio_eq: bool,
    bgm_path: str,
    bgm_volume: float,
    auto_duck: bool,
) -> float:
    """Apply Speed, Auto Trim Silence, Studio Voice EQ, and Auto-Ducking BGM via FFmpeg."""
    ffmpeg = _find_bin("ffmpeg")
    need_fx = (
        abs(speed - 1.0) > 0.01
        or trim_silence
        or studio_eq
        or bool(bgm_path)
    )
    if not need_fx or not ffmpeg:
        if raw_wav != out_wav:
            shutil.copyfile(raw_wav, out_wav)
        return _probe_duration(out_wav)

    # Step 1: Process voice chain into intermediate WAV so we know exact final duration for fade-out
    voice_filters: list[str] = []
    if trim_silence:
        voice_filters.append(
            "silenceremove=start_periods=1:start_duration=0.05:start_threshold=-42dB:"
            "stop_periods=-1:stop_duration=0.32:stop_threshold=-42dB"
        )
    if abs(speed - 1.0) > 0.01:
        clamped = max(0.5, min(2.0, float(speed)))
        voice_filters.append(f"atempo={clamped:.3f}")
    if studio_eq:
        voice_filters.append(
            "highpass=f=75,"
            "equalizer=f=180:t=q:w=1.2:g=2.5,"
            "equalizer=f=3200:t=q:w=1.2:g=2.0,"
            "acompressor=threshold=-18dB:ratio=3:attack=15:release=150,"
            "alimiter=limit=0.95"
        )

    tmp_proc_voice: str | None = None
    try:
        if voice_filters:
            fd, tmp_proc_voice = tempfile.mkstemp(prefix="vieneu_vfx_", suffix=".wav")
            os.close(fd)
            proc = subprocess.run(
                [
                    ffmpeg,
                    "-y",
                    "-i",
                    raw_wav,
                    "-af",
                    ",".join(voice_filters),
                    "-c:a",
                    "pcm_s16le",
                    "-ar",
                    "24000",
                    tmp_proc_voice,
                ],
                capture_output=True,
                text=True,
            )
            if proc.returncode != 0 or not os.path.exists(tmp_proc_voice):
                raise RuntimeError(f"Lỗi xử lý hiệu ứng giọng: {proc.stderr[-300:]}")
            voice_src = tmp_proc_voice
        else:
            voice_src = raw_wav

        voice_dur = _probe_duration(voice_src)

        if not bgm_path:
            shutil.copyfile(voice_src, out_wav)
            return voice_dur

        vol = max(0.02, min(0.80, float(bgm_volume)))
        fade_dur = min(0.9, max(0.25, voice_dur * 0.15))
        fade_start = max(0.0, voice_dur - fade_dur)

        if auto_duck:
            # Split voice for sidechain ducking + mix cleanly with smooth fade-out BGM
            filter_complex = (
                f"[0:a]asplit=2[v_mix][v_sc];"
                f"[1:a]volume={vol:.3f},atrim=0:{voice_dur:.3f},asetpts=PTS-STARTPTS,"
                f"afade=t=out:st={fade_start:.3f}:d={fade_dur:.3f}[bgm_base];"
                f"[bgm_base][v_sc]sidechaincompress=threshold=0.03:ratio=4.5:attack=25:release=320[bgm_duck];"
                f"[v_mix][bgm_duck]amix=inputs=2:duration=first:dropout_transition=2:normalize=0,"
                f"alimiter=limit=0.96[out]"
            )
        else:
            filter_complex = (
                f"[1:a]volume={vol:.3f},atrim=0:{voice_dur:.3f},asetpts=PTS-STARTPTS,"
                f"afade=t=out:st={fade_start:.3f}:d={fade_dur:.3f}[bgm];"
                f"[0:a][bgm]amix=inputs=2:duration=first:dropout_transition=2:normalize=0,"
                f"alimiter=limit=0.96[out]"
            )

        proc = subprocess.run(
            [
                ffmpeg,
                "-y",
                "-i",
                voice_src,
                "-stream_loop",
                "-1",
                "-i",
                bgm_path,
                "-filter_complex",
                filter_complex,
                "-map",
                "[out]",
                "-c:a",
                "pcm_s16le",
                "-ar",
                "24000",
                out_wav,
            ],
            capture_output=True,
            text=True,
        )
        if proc.returncode != 0 or not os.path.exists(out_wav):
            raise RuntimeError(f"Lỗi trộn nhạc nền (ffmpeg): {proc.stderr[-300:]}")
        return _probe_duration(out_wav)
    finally:
        if tmp_proc_voice and os.path.exists(tmp_proc_voice):
            try:
                os.remove(tmp_proc_voice)
            except OSError:
                pass


def _fmt_srt_time(sec: float) -> str:
    ms_total = max(0, int(round(sec * 1000)))
    hrs = ms_total // 3_600_000
    rem = ms_total % 3_600_000
    mins = rem // 60_000
    rem %= 60_000
    secs = rem // 1000
    ms = rem % 1000
    return f"{hrs:02d}:{mins:02d}:{secs:02d},{ms:03d}"


def _build_srt(text: str, total_duration: float) -> str:
    """Split Vietnamese script into punchy TikTok/CapCut subtitle chunks and align timestamps."""
    clean = re.sub(r"\s+", " ", (text or "").strip())
    if not clean:
        return ""

    # Split by punctuation first
    raw_clauses = [c.strip() for c in re.split(r"(?<=[.!?;,\n])\s+", clean) if c.strip()]
    chunks: list[str] = []
    max_words = 10
    for clause in raw_clauses:
        words = clause.split()
        if len(words) <= max_words:
            chunks.append(clause)
        else:
            for i in range(0, len(words), max_words):
                chunks.append(" ".join(words[i : i + max_words]))

    if not chunks:
        return ""

    # Weight each chunk by character count + slight pause weight for sentence-ending punctuation
    weights: list[float] = []
    for ch in chunks:
        w = max(4.0, float(len(ch)))
        if ch.endswith((".", "!", "?")):
            w += 5.0
        elif ch.endswith((",", ";")):
            w += 2.5
        weights.append(w)

    total_w = sum(weights) or 1.0
    lines: list[str] = []
    cur = 0.0
    for idx, (ch, w) in enumerate(zip(chunks, weights), start=1):
        seg_dur = total_duration * (w / total_w)
        end = min(total_duration, cur + seg_dur)
        if idx == len(chunks):
            end = total_duration
        lines.append(f"{idx}\n{_fmt_srt_time(cur)} --> {_fmt_srt_time(end)}\n{ch}\n")
        cur = end
    return "\n".join(lines)


class Handler(BaseHTTPRequestHandler):
    def log_message(self, format: str, *args) -> None:
        print(f"[vieneu-worker] {format % args}", flush=True)

    def _send_json(self, status: int, payload: dict) -> None:
        raw = json.dumps(payload, ensure_ascii=False).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_GET(self) -> None:
        if self.path == "/health":
            self._send_json(200, {"ok": True, "voices": PRESET_VOICES})
            return
        self._send_json(404, {"ok": False, "error": "Not found"})

    def do_POST(self) -> None:
        if self.path != "/synthesize":
            self._send_json(404, {"ok": False, "error": "Not found"})
            return

        try:
            length = int(self.headers.get("Content-Length", "0"))
            body = json.loads(self.rfile.read(length).decode("utf-8"))
            text = (body.get("text") or "").strip()
            voice_id = (body.get("voice_id") or "").strip()
            ref_audio = (body.get("ref_audio") or "").strip()
            bgm_path = (body.get("bgm_path") or "").strip()
            bgm_volume = float(body.get("bgm_volume", 0.15))
            speed = float(body.get("speed", 1.0))
            trim_silence = bool(body.get("trim_silence", False))
            studio_eq = bool(body.get("studio_eq", False))
            auto_duck = bool(body.get("auto_duck", True))
            output_path = (body.get("output_path") or "").strip()
            srt_output_path = (body.get("srt_output_path") or "").strip()

            if not text:
                self._send_json(400, {"ok": False, "error": "Văn bản không được để trống"})
                return

            if not output_path:
                out_dir = Path(__file__).resolve().parent.parent / "outputs"
                out_dir.mkdir(parents=True, exist_ok=True)
                output_path = str(out_dir / f"vieneu_{int(time.time())}.wav")
            else:
                Path(output_path).parent.mkdir(parents=True, exist_ok=True)

            if bgm_path and not os.path.exists(bgm_path):
                self._send_json(400, {"ok": False, "error": f"Không tìm thấy file nhạc nền: {bgm_path}"})
                return

            t0 = time.time()
            tmp_ref: str | None = None
            tmp_raw: str | None = None
            try:
                if ref_audio:
                    if not os.path.exists(ref_audio):
                        self._send_json(400, {"ok": False, "error": f"Không tìm thấy file giọng mẫu: {ref_audio}"})
                        return
                    wav_ref, tmp_ref = _ensure_wav(ref_audio)
                    audio = tts.infer(text=text, ref_audio=wav_ref)
                elif voice_id:
                    voice_data = tts.get_preset_voice(voice_id)
                    audio = tts.infer(text=text, voice=voice_data)
                else:
                    audio = tts.infer(text=text)

                fd, tmp_raw = tempfile.mkstemp(prefix="vieneu_raw_", suffix=".wav")
                os.close(fd)
                tts.save(audio, tmp_raw)

                final_dur = _process_audio_fx(
                    raw_wav=tmp_raw,
                    out_wav=output_path,
                    speed=speed,
                    trim_silence=trim_silence,
                    studio_eq=studio_eq,
                    bgm_path=bgm_path,
                    bgm_volume=bgm_volume,
                    auto_duck=auto_duck,
                )

                srt_path_out: str | None = None
                if srt_output_path:
                    Path(srt_output_path).parent.mkdir(parents=True, exist_ok=True)
                    srt_content = _build_srt(text, final_dur)
                    Path(srt_output_path).write_text(srt_content, encoding="utf-8")
                    srt_path_out = srt_output_path
            finally:
                for tmp in (tmp_ref, tmp_raw):
                    if tmp and os.path.exists(tmp):
                        try:
                            os.remove(tmp)
                        except OSError:
                            pass

            elapsed = time.time() - t0
            self._send_json(
                200,
                {
                    "ok": True,
                    "output_path": output_path,
                    "srt_path": srt_path_out,
                    "duration_sec": round(final_dur, 2),
                    "elapsed_sec": round(elapsed, 2),
                },
            )
        except Exception as exc:
            traceback.print_exc()
            self._send_json(500, {"ok": False, "error": str(exc)})


if __name__ == "__main__":
    server = ThreadingHTTPServer((HOST, PORT), Handler)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
