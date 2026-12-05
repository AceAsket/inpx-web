import unittest
import json
import threading
import urllib.request
import urllib.error
import xml.etree.ElementTree as ET
import os
import subprocess
import sys
import tempfile
from pathlib import Path
from unittest.mock import patch
from http.server import ThreadingHTTPServer
import server
import speech_options
from server import normalize_numbers, normalize_text, split_text
from speech_options import (
    normalize_options,
    dictionary_replacer,
    tuned_chunks,
    validate_segments,
    trailing_pause,
    _split_sentences,
)
from accentuation import StressProcessor, context_blocks


class TextPreparationTests(unittest.TestCase):
    def test_stress_is_default_and_can_be_disabled_at_startup(self):
        for flag, expected in ((None, "True"), ("false", "False"), ("TRUE", "True")):
            env = dict(os.environ)
            env.pop("SILERO_STRESS_ENABLED", None)
            if flag is not None:
                env["SILERO_STRESS_ENABLED"] = flag
            result = subprocess.check_output([sys.executable, "-c", "import server; print(server.STRESS.enabled, server.STRESS.model is None)"], env=env, text=True)
            self.assertEqual(result.strip(), expected + " True", "Disabled/default imports must not load a stress model")

    def test_stress_is_lazy_restores_threads_and_precedes_ssml(self):
        calls = []
        class Accentor:
            def to(self, **kwargs):
                calls.append(kwargs)
            def __call__(self, text, **kwargs):
                calls.append(text)
                self_assert.assertNotIn("<speak>", text)
                self_assert.assertIn("Герми+она", text)
                return text.replace("замок", "з+амок")
        self_assert = self
        original_threads = server.torch.get_num_threads()
        def loader():
            server.torch.set_num_threads(1)
            calls.append("load")
            return Accentor()
        try:
            server.torch.set_num_threads(3)
            disabled = StressProcessor(False, loader)
            self.assertEqual(disabled("текст"), "текст")
            self.assertEqual(calls, [])
            self.assertEqual(disabled.cache_identity, "")
            enabled = StressProcessor(True, loader)
            options = normalize_options(dict(dictionary="Гермиона = Герми+она", pitch="low"))
            chunks = list(tuned_chunks([dict(text="Гермиона увидела замок.")], options, normalize_numbers, accentuate=enabled))
            self.assertEqual(server.torch.get_num_threads(), 3)
            self.assertIn("Герми+она", chunks[0][0])
            self.assertIn("з+амок", chunks[0][0])
            enabled("Герми+она закрыла книгу.")
            self.assertEqual(calls.count("load"), 1)
        finally:
            server.torch.set_num_threads(original_threads)

    def test_stress_context_calls_are_bounded_and_preserve_text(self):
        text = "Первое предложение. Следующее предложение! " * 200
        blocks = list(context_blocks(text))
        self.assertGreater(len(blocks), 1)
        self.assertTrue(all(len(block) <= 1500 for block in blocks))
        self.assertEqual(" ".join(blocks), text.strip())
        blocks = list(context_blocks("я" * 1499 + "+а"))
        self.assertTrue(all(not block.endswith("+") for block in blocks))

    def test_external_stress_disables_all_builtin_accentuation_flags(self):
        original = (server.MODEL, server.STRESS, server.SPEED, server.SPEED_MEASURED)
        calls = []
        class Tts:
            symbols = "-\u2013"

            def apply_tts(self, **kwargs):
                calls.append(kwargs)
                return server.torch.zeros(10)
        class Accentor:
            def to(self, **kwargs):
                pass
            def __call__(self, text, **kwargs):
                return text.replace("замок", "з+амок").replace(" - ", " \u2014 ")
        try:
            server.MODEL = Tts()
            server.STRESS = StressProcessor(True, lambda: Accentor())
            with tempfile.TemporaryDirectory() as directory, patch("server.subprocess.Popen") as encoder:
                encoder.return_value.wait.return_value = 0
                encoder.return_value.poll.return_value = 0
                options = normalize_options(dict(dictionary="Гермиона = Герми+она", chapterPauseMs=1000))
                text = "Гермиона увидела *замок* - и улыбнулась^."
                server.synthesize(text, "xenia", directory, options=options,
                                  segments=[dict(text=text, chapterEnd=True)])
                self.assertIn("Герми+она", calls[0]["ssml_text"])
                self.assertIn("з+амок \u2013 и улыбнулась", calls[0]["ssml_text"])
                self.assertNotIn("^", calls[0]["ssml_text"])
                self.assertNotIn("*", calls[0]["ssml_text"])
                for key in ("put_accent", "put_yo", "put_stress_homo", "put_yo_homo", "stress_single_vowel"):
                    self.assertIs(calls[0][key], False)
                encoder.return_value.stdin.write.assert_any_call(bytes(server.SAMPLE_RATE * 2))
        finally:
            server.MODEL, server.STRESS, server.SPEED, server.SPEED_MEASURED = original

    def test_speech_controls_and_dictionary_are_bounded(self):
        for value in ([], {"pitch": "loud"}, {"sentencePauseMs": True}, {"chapterPauseMs": 10001},
                      {"paragraphPauseMs": -1}, {"dictionary": "Имя = <break/>"}, {"dictionary": "Имя = +слово"},
                      {"dictionary": "Имя = имя\nимя = имя"}):
            with self.assertRaises(ValueError):
                normalize_options(value)
        replace = dictionary_replacer("Гермиона = Герми+она\nНью Йорк = Нью-Й+орк")
        self.assertEqual(replace("ГЕРМИОНА, Гермиона! Гермионы. Нью Йорк."), "Герми+она, Герми+она! Гермионы. Нью-Й+орк.")
        with self.assertRaises(ValueError):
            dictionary_replacer("а = " + "я" * 200)("а " * 20000)

    def test_ssml_escapes_book_text_and_preserves_controls(self):
        options = normalize_options(dict(pitch="low", sentencePauseMs=300, paragraphPauseMs=1000,
                                        chapterPauseMs=2000, dictionary="Гермиона = Герми+она"))
        segments = [dict(text='Гермиона сказала: <голос> & текст. Второе предложение!\n\nСледующий абзац.', chapterEnd=True)]
        chunks = list(tuned_chunks(segments, options, normalize_numbers))
        roots = [ET.fromstring(ssml) for ssml, _ in chunks]
        text = " ".join("".join(root.itertext()) for root in roots)
        self.assertIn("Герми+она сказала: <голос> & текст.", text)
        self.assertTrue(all(root.find("prosody").get("pitch") == "low" for root in roots))
        self.assertEqual([node.get("time") for root in roots for node in root.iter("break")], ["300ms", "1000ms", "2000ms"])
        self.assertNotIn("rate=", "".join(ssml for ssml, _ in chunks), "Speed remains a player setting")
        self.assertEqual([trailing_pause(ssml)[1] for ssml, _ in chunks], [1000, 2000])
        self.assertNotIn('time="2000ms"', trailing_pause(chunks[-1][0])[0], 'Trailing pauses must be encoded as actual silence')

    def test_long_ssml_is_split_before_markup_and_chapter_pause_only_at_boundary(self):
        options = normalize_options(dict(chapterPauseMs=5000))
        segments = [dict(text="Длинное предложение без точки " * 100, chapterEnd=False),
                    dict(text="Конец главы.", chapterEnd=True)]
        chunks = list(tuned_chunks(segments, options, normalize_numbers))
        self.assertGreater(len(chunks), 2)
        self.assertTrue(all(count <= 700 for _, count in chunks))
        self.assertEqual("".join(ssml for ssml, _ in chunks).count('time="5000ms"'), 1)
        for ssml, _ in chunks:
            ET.fromstring(ssml)
        with self.assertRaises(ValueError):
            validate_segments([dict(text="текст", chapterEnd="yes")], "текст")

    def test_numbers_and_chapter_separators(self):
        self.assertEqual(normalize_numbers("Глава 123"), "Глава сто двадцать три")
        self.assertEqual(list(split_text("***\n\n123\n\n—\n\nТекст книги.")),
                         ["сто двадцать три", "Текст книги."])

    def test_unsupported_foreign_paragraphs(self):
        self.assertEqual(list(split_text("Hello\n\nРусский текст.")), ["Русский текст."])
        self.assertEqual(list(split_text("Ёё")), ["Ёё"])

    def test_book_symbols_and_mixed_alphabets_in_ssml(self):
        text = "Е\u0308лка\u200bи за\u0301мок\x1b. Bonjour, hello \u6f22."
        self.assertEqual(list(split_text(text)), ["Ёлка и з+амок. Bonjour, hello \u6f22."])
        options = normalize_options(dict(dictionary="Bonjour = бонж+ур", pitch="low"))
        ssml, _ = next(tuned_chunks([dict(text=text)], options, normalize_text))
        spoken = "".join(ET.fromstring(ssml).itertext())
        self.assertIn("Ёлка и з+амок.", spoken)
        self.assertIn("бонж+ур", spoken)
        self.assertNotIn("hello", spoken)
        self.assertNotIn("\u6f22", spoken)

    def test_long_paragraphs_preserve_text_and_bound_calls(self):
        text = "Первое предложение. Второе предложение! " * 50
        chunks = list(split_text(text))
        self.assertGreater(len(chunks), 1)
        self.assertTrue(all(0 < len(chunk) <= 700 for chunk in chunks))
        self.assertEqual(" ".join(chunks), text.strip())

    def test_long_numeric_identifiers_do_not_overflow(self):
        text = "1" * 100
        chunks = list(split_text(text))
        self.assertEqual(" ".join(chunks), " ".join(["один"] * 100))

    def test_progress_history_is_bounded_and_does_not_retain_text(self):
        original = server.JOBS
        server.JOBS = {}
        try:
            for index in range(140):
                server.update_job(f"{index:064x}", state="ready", progress=1, remainingSeconds=0)
            self.assertEqual(len(server.JOBS), 128)
            self.assertTrue(all(set(job) == {"state", "progress", "remainingSeconds"} for job in server.JOBS.values()))
        finally:
            server.JOBS = original

    def test_estimate_and_progress_endpoints_require_service_key(self):
        original = server.API_KEY
        server.API_KEY = "test-only-key"
        http = ThreadingHTTPServer(("127.0.0.1", 0), server.Handler)
        thread = threading.Thread(target=http.serve_forever, daemon=True)
        thread.start()
        base = f"http://127.0.0.1:{http.server_address[1]}"
        request_id = "a" * 64
        server.update_job(request_id, state="generating", progress=0.5, remainingSeconds=12)
        try:
            with self.assertRaises(urllib.error.HTTPError) as error:
                urllib.request.urlopen(base + "/estimate")
            self.assertEqual(error.exception.code, 401)
            headers = {"Authorization": "Bearer test-only-key"}
            with urllib.request.urlopen(urllib.request.Request(base + "/estimate", headers=headers)) as response:
                estimate = json.load(response)
            self.assertGreater(estimate["charactersPerSecond"], 0)
            with urllib.request.urlopen(urllib.request.Request(base + "/jobs/" + request_id, headers=headers)) as response:
                status = json.load(response)
            self.assertEqual(status["progress"], 0.5)
            self.assertEqual(status["remainingSeconds"], 12)
        finally:
            http.shutdown()
            http.server_close()
            thread.join(timeout=2)
            server.API_KEY = original
            server.JOBS.pop(request_id, None)

    def test_cancel_before_start_and_between_chunks_releases_encoder(self):
        original = (server.MODEL, server.STRESS)
        request_id = "c" * 64
        calls = []
        class Tts:
            def apply_tts(self, **kwargs):
                calls.append(kwargs)
                server.cancel_job(request_id)
                return server.torch.zeros(10)
        try:
            server.MODEL = Tts()
            server.STRESS = StressProcessor(False)
            server.cancel_job(request_id)
            with tempfile.TemporaryDirectory() as directory:
                with self.assertRaises(server.SynthesisCancelled):
                    server.synthesize("Русский текст", "xenia", directory, request_id)
                self.assertEqual(calls, [])
                server.CANCELLATIONS.pop(request_id)
                with patch("server.subprocess.Popen") as encoder:
                    encoder.return_value.poll.return_value = None
                    with self.assertRaises(server.SynthesisCancelled):
                        server.synthesize("Русский текст. " * 200, "xenia", directory, request_id)
                    self.assertEqual(len(calls), 1, "Cancellation must prevent the next expensive model call")
                    encoder.return_value.kill.assert_called_once()
                    encoder.return_value.wait.assert_called_once_with(timeout=10)
        finally:
            server.MODEL, server.STRESS = original
            server.CANCELLATIONS.pop(request_id, None)
            server.JOBS.pop(request_id, None)

    def test_cancel_endpoint_requires_key_and_records_early_cancellation(self):
        original = server.API_KEY
        server.API_KEY = "cancel-test-key"
        http = ThreadingHTTPServer(("127.0.0.1", 0), server.Handler)
        thread = threading.Thread(target=http.serve_forever, daemon=True)
        thread.start()
        request_id = "d" * 64
        url = f"http://127.0.0.1:{http.server_address[1]}/jobs/{request_id}/cancel"
        try:
            with self.assertRaises(urllib.error.HTTPError) as error:
                urllib.request.urlopen(urllib.request.Request(url, data=b""))
            self.assertEqual(error.exception.code, 401)
            with urllib.request.urlopen(urllib.request.Request(url, data=b"", headers={"Authorization": "Bearer cancel-test-key"})) as response:
                self.assertEqual(response.status, 200)
            with self.assertRaises(server.SynthesisCancelled):
                server.check_cancelled(request_id)
        finally:
            http.shutdown()
            http.server_close()
            thread.join(timeout=2)
            server.API_KEY = original
            server.CANCELLATIONS.pop(request_id, None)
            server.JOBS.pop(request_id, None)

    def test_plus_prefix_does_not_infinite_loop_in_splitters(self):
        pathological = "+ " + ("а" * 900)
        chunks = list(split_text(pathological, limit=700))
        self.assertGreaterEqual(len(chunks), 2)
        blocks = list(context_blocks("+ " + ("а" * 1600), limit=1500))
        self.assertGreaterEqual(len(blocks), 2)
        options = normalize_options({})
        tuned = list(tuned_chunks([dict(text=pathological)], options, normalize_text, limit=700))
        self.assertGreaterEqual(len(tuned), 2)

    def test_sentence_splitting_is_linear_without_redos(self):
        import time
        options = normalize_options({})
        text = "слово " * 8000
        started = time.monotonic()
        chunks = list(tuned_chunks([dict(text=text)], options, normalize_text))
        elapsed = time.monotonic() - started
        self.assertGreater(len(chunks), 50)
        self.assertLess(elapsed, 2.0)

    def test_sentence_splitting_dots_redos_is_linear(self):
        import time
        self.assertEqual(
            _split_sentences('Первое предложение. "Второе?!" Третье... «Четвёртое»! Привет."! Мир'),
            ['Первое предложение.', '"Второе?!"', 'Третье...', '«Четвёртое»!', 'Привет."!', 'Мир'],
        )
        for payload in ("." * 20000 + "а", "." * 20000 + '"' * 5000 + "а"):
            started = time.monotonic()
            sentences = _split_sentences(payload)
            elapsed = time.monotonic() - started
            self.assertEqual(sentences, [payload])
            self.assertLess(elapsed, 1.0)
        options = normalize_options({})
        started = time.monotonic()
        chunks = list(tuned_chunks([dict(text="." * 20000 + "а")], options, normalize_text))
        elapsed = time.monotonic() - started
        self.assertGreater(len(chunks), 20)
        self.assertLess(elapsed, 1.0)

    def test_tempdir_failure_releases_lock_for_next_request(self):
        original = server.API_KEY
        server.API_KEY = "test-key"
        http = server.BoundedThreadingHTTPServer(("127.0.0.1", 0), server.Handler)
        thread = threading.Thread(target=http.serve_forever, daemon=True)
        thread.start()
        base = f"http://127.0.0.1:{http.server_address[1]}"
        headers = {"Authorization": "Bearer test-key", "Content-Type": "application/json"}
        req1_id = "e" * 64
        req2_id = "f" * 64
        try:
            with patch("server.tempfile.TemporaryDirectory", side_effect=OSError("No space left on device")):
                with self.assertLogs(level="ERROR") as logs:
                    req = urllib.request.Request(
                        base + "/synthesize",
                        data=json.dumps({"text": "Привет мир", "speaker": "xenia", "requestId": req1_id}).encode(),
                        headers=headers,
                    )
                    with self.assertRaises(urllib.error.HTTPError) as err:
                        urllib.request.urlopen(req)
                    self.assertEqual(err.exception.code, 500)
                self.assertTrue(any("Synthesis failed" in line for line in logs.output))
            self.assertEqual(server.JOBS[req1_id]["state"], "error")
            self.assertFalse(server.LOCK.locked())

            def fake_synthesize(text, speaker, directory, request_id="", options=None, segments=None):
                output = Path(directory) / "speech.mp3"
                output.write_bytes(b"ID3-test-mp3")
                server.update_job(request_id, state="ready", progress=1, remainingSeconds=0)
                return output

            with patch("server.synthesize", side_effect=fake_synthesize):
                req = urllib.request.Request(
                    base + "/synthesize",
                    data=json.dumps({"text": "Привет мир", "speaker": "xenia", "requestId": req2_id}).encode(),
                    headers=headers,
                )
                with urllib.request.urlopen(req) as response:
                    self.assertEqual(response.status, 200)
                    self.assertEqual(response.read(), b"ID3-test-mp3")
            self.assertFalse(server.LOCK.locked())
        finally:
            http.shutdown()
            http.server_close()
            thread.join(timeout=2)
            server.API_KEY = original
            server.JOBS.pop(req1_id, None)
            server.JOBS.pop(req2_id, None)

    def test_pre_header_socket_errors_return_500_not_cancelled(self):
        from http.client import IncompleteRead
        original = server.API_KEY
        server.API_KEY = "test-key"
        httpd = server.BoundedThreadingHTTPServer(("127.0.0.1", 0), server.Handler)
        thread = threading.Thread(target=httpd.serve_forever, daemon=True)
        thread.start()
        base = f"http://127.0.0.1:{httpd.server_address[1]}"
        headers = {"Authorization": "Bearer test-key", "Content-Type": "application/json"}
        request_ids = []
        try:
            cases = (
                (TimeoutError("model download timed out"), "1" * 64),
                (BrokenPipeError("ffmpeg stdin broken"), "2" * 64),
                (ConnectionResetError("upstream reset"), "3" * 64),
            )
            for exc, request_id in cases:
                request_ids.append(request_id)
                with patch("server.synthesize", side_effect=exc):
                    with self.assertLogs(level="ERROR") as logs:
                        req = urllib.request.Request(
                            base + "/synthesize",
                            data=json.dumps({"text": "Привет мир", "speaker": "xenia", "requestId": request_id}).encode(),
                            headers=headers,
                        )
                        with self.assertRaises(urllib.error.HTTPError) as err:
                            urllib.request.urlopen(req)
                        self.assertEqual(err.exception.code, 500)
                        body = json.loads(err.exception.read().decode("utf-8"))
                        self.assertIn("error", body)
                    self.assertTrue(any("Synthesis failed" in line for line in logs.output))
                self.assertEqual(server.JOBS[request_id]["state"], "error")
                self.assertFalse(server.LOCK.locked())

            post_header_id = "4" * 64
            request_ids.append(post_header_id)

            def fake_synthesize(text, speaker, directory, request_id="", options=None, segments=None):
                output = Path(directory) / "speech.mp3"
                output.write_bytes(b"ID3-stream-bytes")
                server.update_job(request_id, state="ready", progress=1, remainingSeconds=0)
                return output

            with patch("server.synthesize", side_effect=fake_synthesize), \
                 patch("server.shutil.copyfileobj", side_effect=BrokenPipeError("client disconnected")), \
                 self.assertNoLogs(level="ERROR"):
                req = urllib.request.Request(
                    base + "/synthesize",
                    data=json.dumps({"text": "Привет мир", "speaker": "xenia", "requestId": post_header_id}).encode(),
                    headers=headers,
                )
                with urllib.request.urlopen(req) as response:
                    self.assertEqual(response.status, 200)
                    with self.assertRaises(IncompleteRead):
                        response.read()
            self.assertEqual(server.JOBS[post_header_id]["state"], "ready")
            self.assertFalse(server.LOCK.locked())
        finally:
            httpd.shutdown()
            httpd.server_close()
            thread.join(timeout=2)
            server.API_KEY = original
            for request_id in request_ids:
                server.JOBS.pop(request_id, None)

    def test_non_ascii_authorization_and_value_error_http_status(self):
        original = server.API_KEY
        server.API_KEY = "test-key"
        http = server.BoundedThreadingHTTPServer(("127.0.0.1", 0), server.Handler)
        thread = threading.Thread(target=http.serve_forever, daemon=True)
        thread.start()
        base = f"http://127.0.0.1:{http.server_address[1]}"
        try:
            self.assertFalse(server._authorized("Bearer кириллица"))
            self.assertTrue(server._authorized("Bearer test-key"))
            headers = {"Authorization": "Bearer test-key", "Content-Type": "application/json"}
            with patch("server.synthesize", side_effect=ValueError("Normalized text exceeds synthesis limit")):
                req = urllib.request.Request(
                    base + "/synthesize",
                    data=json.dumps({"text": "Привет мир", "speaker": "xenia"}).encode(),
                    headers=headers,
                )
                with self.assertRaises(urllib.error.HTTPError) as err:
                    urllib.request.urlopen(req)
                self.assertEqual(err.exception.code, 400)
        finally:
            http.shutdown()
            http.server_close()
            thread.join(timeout=2)
            server.API_KEY = original

    def test_model_checksum_verification(self):
        with tempfile.TemporaryDirectory() as directory:
            sample = os.path.join(directory, "model.pt")
            with open(sample, "wb") as handle:
                handle.write(b"fake-model-bytes")
            with self.assertRaises(ValueError):
                server.verify_model_file(sample, "v5_6_ru")
            with self.assertRaises(ValueError):
                server.verify_model_file(sample, "v5_99_ru")
            with patch.dict(os.environ, {"SILERO_MODEL_SHA256": server.file_sha256(sample)}):
                server.verify_model_file(sample, "v5_99_ru")

    def test_text_prep_caches_numbers_and_stress_and_isolates_dictionary_changes(self):
        server._digits_to_words.cache_clear()
        server._normalize_numbers_cached.cache_clear()
        server._normalize_text_cached.cache_clear()
        speech_options._apply_dictionary_cached.cache_clear()

        num2words_calls = []
        real_num2words = server.num2words

        def counting_num2words(value, **kwargs):
            num2words_calls.append(value)
            return real_num2words(value, **kwargs)

        accentor_calls = []

        class CountingAccentor:
            def to(self, **kwargs):
                pass

            def __call__(self, text, **kwargs):
                accentor_calls.append(text)
                return text.replace("замок", "з+амок")

        try:
            with patch("server.num2words", side_effect=counting_num2words):
                first = normalize_text("Глава 1984. Параграф 42.")
                second = normalize_text("Глава 1984. Параграф 42.")
                self.assertEqual(first, second)
                self.assertEqual(num2words_calls, [1984, 42])
                self.assertGreaterEqual(server._normalize_text_cached.cache_info().hits, 1)

                # Different sentence reusing an already-normalized number hits _digits_to_words cache.
                reused_num = normalize_numbers("Страница 1984.")
                self.assertIn("тысяча девятьсот восемьдесят четыре", reused_num)
                self.assertEqual(num2words_calls, [1984, 42])

                # Repeated previews/speaker comparisons with same text & dictionary avoid duplicate accentor calls.
                stress = StressProcessor(True, lambda: CountingAccentor())
                text = "Гермиона открыла замок в 1984 году."
                options_low = normalize_options(dict(dictionary="Гермиона = Герми+она", pitch="low"))
                options_high = normalize_options(
                    dict(dictionary="Гермиона = Герми+она", pitch="high", sentencePauseMs=400)
                )

                chunks_low = list(tuned_chunks([dict(text=text)], options_low, normalize_text, accentuate=stress))
                self.assertEqual(len(accentor_calls), 1)
                self.assertEqual(stress.cache_info().misses, 1)
                self.assertEqual(stress.cache_info().hits, 0)
                self.assertIn("з+амок", chunks_low[0][0])

                chunks_high = list(tuned_chunks([dict(text=text)], options_high, normalize_text, accentuate=stress))
                self.assertEqual(len(accentor_calls), 1, "Repeated text with identical dictionary must hit stress cache")
                self.assertEqual(stress.cache_info().hits, 1)
                self.assertIn('pitch="high"', chunks_high[0][0])
                self.assertIn('time="400ms"', chunks_high[0][0])
                self.assertIn("з+амок", chunks_high[0][0])

                # Dictionary change altering the text must never serve stale cached text.
                options_alt = normalize_options(
                    dict(dictionary="Гермиона = Герми+она\nзамок = зам+ок", pitch="high")
                )
                chunks_alt = list(tuned_chunks([dict(text=text)], options_alt, normalize_text, accentuate=stress))
                self.assertEqual(len(accentor_calls), 2)
                self.assertIn("зам+ок", chunks_alt[0][0])
                self.assertNotIn("з+амок", chunks_alt[0][0])

                # Dictionary fingerprint change isolates stress cache even when normalized text is identical.
                options_other_dict = normalize_options(
                    dict(dictionary="Гермиона = Герми+она\nдругое = друг+ое", pitch="high")
                )
                list(tuned_chunks([dict(text=text)], options_other_dict, normalize_text, accentuate=stress))
                self.assertEqual(len(accentor_calls), 3)

                # Disabling stress bypasses cached accented output and returns plain text.
                stress.enabled = False
                self.assertEqual(stress("Герми+она открыла замок."), "Герми+она открыла замок.")
                self.assertEqual(len(accentor_calls), 3)

                # Oversized strings bypass the text-level LRU cache to keep memory bounded.
                oversized = ("Слово 1984. " * 450).strip()
                self.assertGreater(len(oversized), server.TEXT_PREP_CACHE_MAX_CHARS)
                before_size = server._normalize_text_cached.cache_info().currsize
                normalized_long = normalize_text(oversized)
                self.assertIn("тысяча девятьсот восемьдесят четыре", normalized_long)
                self.assertEqual(server._normalize_text_cached.cache_info().currsize, before_size)
        finally:
            server._digits_to_words.cache_clear()
            server._normalize_numbers_cached.cache_clear()
            server._normalize_text_cached.cache_clear()
            speech_options._apply_dictionary_cached.cache_clear()


if __name__ == "__main__":
    unittest.main()
