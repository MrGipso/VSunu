"""Слова песни через Whisper: hear.py <папка модели> <звук> <[[начало, конец], …]>.

Запускается Python из ComfyUI, там уже есть torch и transformers. Печатает JSON
{"language": "ru", "texts": ["строка\nстрока", …]}, по тексту на каждый отрезок.
"""
import collections
import json
import re
import subprocess
import sys

import numpy as np
import torch
from transformers import WhisperForConditionalGeneration, WhisperProcessor, logging

RATE = 16000
# запас до и после: темп в нотах округлён, и время такта немного плывёт;
# где Whisper услышал ерунду, вторая попытка начинается раньше
PADS = [(0.5, 0.5), (2.5, 0.5)]
# Whisper подписывает так места, где слов нет
INVENTED = re.compile(r"субтитр|dimatorzok|продолжение следует|редактор|корректор|спасибо за просмотр|подписывайтесь|subtitle|amara|choir sings|music playing|thank(s| you) for watching|^\W*(\w+ )?музыка\W*$", re.I)
# «о-о-о-о» и одно слово много раз подряд
STUCK = re.compile(r"(\b\w+\b)(?:[\s,.!-]+\1\b){5,}", re.I)

# Средняя уверенность в слове у лучшей части песни. Внятные слова дают от -1.1
# до -1.8, неразборчивое пение около -2.5, пение без слов от -2.9 и ниже.
SURE = -2.7


def main():
    model_path, audio_path, spans = sys.argv[1], sys.argv[2], json.loads(sys.argv[3])
    logging.set_verbosity_error()
    raw = subprocess.run([sys.argv[4], "-nostdin", "-v", "error", "-i", audio_path, "-vn", "-ac", "1", "-ar", str(RATE), "-f", "f32le", "-"], capture_output=True, check=True).stdout
    sound = np.frombuffer(raw, np.float32)
    device, dtype = ("cuda", torch.float16) if torch.cuda.is_available() else ("cpu", torch.float32)
    processor = WhisperProcessor.from_pretrained(model_path)
    model = WhisperForConditionalGeneration.from_pretrained(model_path, dtype=dtype).to(device)
    tokenizer = processor.tokenizer
    texts, language, best = [""] * len(spans), "", -99.0
    for before, after in PADS:
        empty = [i for i, text in enumerate(texts) if not text]
        for some in (empty[i:i + 8] for i in range(0, len(empty), 8)):
            clips = [sound[max(0, int((spans[i][0] - before) * RATE)):int((spans[i][1] + after) * RATE)][:30 * RATE] for i in some]
            clips = [clip if len(clip) else np.zeros(RATE, np.float32) for clip in clips]
            batch = processor(clips, sampling_rate=RATE, return_tensors="pt").input_features.to(device, dtype)
            with torch.no_grad():
                if not language:
                    votes = collections.Counter(tokenizer.decode(token).strip("<|>") for token in model.detect_language(batch))
                    language = votes.most_common(1)[0][0]
                tokens = model.generate(batch, language=language, task="transcribe", return_timestamps=True, num_beams=4, max_new_tokens=220, no_repeat_ngram_size=8)
                logits = model(input_features=batch, decoder_input_ids=tokens[:, :-1]).logits.float().log_softmax(-1)
            sure = logits.gather(-1, tokens[:, 1:, None])[..., 0]
            words = tokens[:, 1:] < tokenizer.eos_token_id
            sure = (sure * words).sum(-1) / words.sum(-1).clamp(min=1)
            for i, row, level in zip(some, tokens, sure.tolist()):
                end = min(before, spans[i][0]) + spans[i][1] - spans[i][0]
                lines = [(part["timestamp"][0], part["text"].strip()) for part in tokenizer.decode(row, output_offsets=True)["offsets"]]
                # строка, начатая в самом конце, уже из следующей части
                lines = [line for start, line in lines if line and start < end - 1 and any(map(str.isalpha, line)) and not INVENTED.search(line) and not STUCK.search(line)]
                # одна строка снова и снова — тоже выдумка
                texts[i] = "\n".join(line for line in lines if lines.count(line) < 4)
                if texts[i]:
                    best = max(best, level)
    if best < SURE:
        texts = [""] * len(spans)
    print(json.dumps({"language": language, "texts": texts}, ensure_ascii=False))


main()
