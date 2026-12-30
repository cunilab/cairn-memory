#!/usr/bin/env python3
"""The search models of the test: today's and the candidates in models.json.

    python3 bench/v0.2.0/model.py NAME|all DIR      downloads the pinned files into DIR/NAME and checks them

A vector is made as crates/server/src/worker.rs does it: at most 256 tokens, the mean of all tokens, length 1.
"""
import hashlib
import json
import sys
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
TODAY = "all-MiniLM-L6-v2"
MODELS = {TODAY: json.loads((HERE.parents[1] / "crates/server/assets/minilm/minilm.json").read_text()),
          **{k: v for k, v in json.loads((HERE / "models.json").read_text()).items() if k != "_comment"}}


def download(name, folder):
    model = MODELS[name]
    folder.mkdir(parents=True, exist_ok=True)
    for path, digest in model["files"].items():
        target = folder / Path(path).name
        if not target.is_file():
            urllib.request.urlretrieve(f"https://huggingface.co/{model['repository']}/resolve/{model['revision']}/{path}", target)
        if hashlib.sha256(target.read_bytes()).hexdigest() != digest:
            target.unlink()
            raise SystemExit(f"{name}: wrong checksum for {path}")


class Model:
    def __init__(self, name, folder):
        import onnxruntime
        from tokenizers import Tokenizer
        self.about = MODELS[name]
        self.words = Tokenizer.from_file(str(folder / "tokenizer.json"))
        self.words.no_padding()
        self.words.enable_truncation(256)
        self.net = onnxruntime.InferenceSession(str(next(folder.glob("*.onnx"))), providers=["CPUExecutionProvider"])
        self.inputs = {i.name for i in self.net.get_inputs()}

    def __call__(self, texts, use):
        """use: "question" or "memory". -> one row of 384 numbers for each text."""
        import numpy as np
        rows = []
        for text in texts:          # one at a time: with 8 bits, a neighbour's padding would change the numbers
            ids = np.array([self.words.encode(self.about.get(use, "") + text).ids], dtype=np.int64)
            feed = {"input_ids": ids, "attention_mask": np.ones_like(ids), "token_type_ids": np.zeros_like(ids)}
            tokens = self.net.run(None, {k: v for k, v in feed.items() if k in self.inputs})[0][0]
            mean = tokens.mean(axis=0)
            rows.append(mean / np.linalg.norm(mean))
        return np.array(rows, dtype=np.float32)


if __name__ == "__main__":
    for wanted in MODELS if sys.argv[1] == "all" else sys.argv[1:2]:
        download(wanted, Path(sys.argv[2]) / wanted)
