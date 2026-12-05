"""Optional, lazy CPU accentuation before TTS/SSML. No text is retained."""
from functools import lru_cache
import re
import torch

STRESS_VERSION = "1.5"
STRESS_CACHE_SIZE = 2048


class StressProcessor:
    supports_cache_key = True

    def __init__(self, enabled=False, loader=None, cache_size=STRESS_CACHE_SIZE):
        self.enabled = enabled
        self.model = None
        self.loader = loader
        self._cached_block = lru_cache(maxsize=cache_size)(self._accentuate_block)

    @property
    def cache_identity(self):
        return f"silero-stress-{STRESS_VERSION}-pipeline-v1" if self.enabled else ""

    def load(self):
        if self.model is None:
            threads = torch.get_num_threads()
            try:
                if self.loader is None:
                    from silero_stress import load_accentor
                    loader = load_accentor
                else:
                    loader = self.loader
                model = loader()
                model.to(device="cpu")
                self.model = model
            finally:
                # Importing silero_stress globally changes Torch to one thread.
                torch.set_num_threads(threads)
        return self.model

    def _accentuate_block(self, block, enabled, cache_key):
        if not enabled:
            return block
        model = self.load()
        with torch.inference_mode():
            # Explicit + and ё from the pronunciation dictionary are preserved.
            return model(block, stress_single_vowel=False)

    def cache_info(self):
        return self._cached_block.cache_info()

    def cache_clear(self):
        self._cached_block.cache_clear()

    def __call__(self, text, cache_key=""):
        if not self.enabled:
            return text
        enabled = bool(self.enabled)
        result = []
        for block in context_blocks(text):
            result.append(self._cached_block(block, enabled, cache_key))
        return " ".join(result)


def context_blocks(text, limit=1500):
    """Keep sentence context, bounding neural input even for huge FB2 paragraphs."""
    while len(text) > limit:
        prefix = text[:limit]
        ends = list(re.finditer(r'[.!?…][\"»”]*\s+', prefix))
        cut = ends[-1].end() if ends else prefix.rfind(" ")
        if cut < 1:
            cut = limit
        if cut > 1 and text[cut - 1] == "+":
            cut -= 1
        yield text[:cut].strip()
        text = text[cut:].strip()
    if text:
        yield text
