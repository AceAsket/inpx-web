# Озвучка книг через OpenAI-совместимый TTS API

Начиная с 2.0.5 INPX Web поддерживает универсальный провайдер `INPX_TTS_PROVIDER=openai` для любого сервиса озвучки, реализующего стандартный эндпоинт `POST /v1/audio/speech` (OpenAI Audio Speech API).

Поддерживаются как локальные self-hosted серверы (**VoiceStudio**, **Kokoro-FastAPI**, **OpenedAI-Speech**, **Piper-OpenAI**, **Fish Speech**, **AllTalk** и др.), так и облачный OpenAI API. Для встроенного русского CPU-контейнера Silero по-прежнему используется режим по умолчанию — см. [озвучку через Silero](silero-tts.md).

## Особенности провайдера `openai`

- **Многоязычные книги**: в отличие от Silero, нерусские абзацы и пробы голоса не отклоняются — можно озвучивать книги на английском, русском, немецком, японском и других языках, поддерживаемых вашей моделью.
- **Разбиение на фрагменты**: длинный текст автоматически разбивается по границам абзацев и предложений на фрагменты до 2500 символов, отправляется последовательно в `POST {INPX_TTS_URL}/v1/audio/speech` с JSON `{"model": ..., "input": ..., "voice": ..., "response_format": "mp3"}` и склеивается в единый MP3-файл (с автоматическим удалением повторных ID3v2-заголовков на последующих фрагментах).
- **Прогресс, отмена и кэш**: прогресс и оставшееся время обновляются после каждого фрагмента; закрытие плеера или отмена сразу прерывают текущий HTTP-запрос и не синтезируют оставшиеся части; готовые MP3 кэшируются в `<dataDir>/speech` с учётом лимита `INPX_TTS_CACHE_SIZE_MB`.
- **Локальная оценка времени**: отдельный эндпоинт `/estimate` не требуется — до первого синтеза используется базовая оценка (`60 симв./сек`), после первого завершённого синтеза она автоматически уточняется по реальной скорости вашего сервера.
- **Настраиваемый список голосов**: переменная `INPX_TTS_VOICES` задаёт список голосов для интерфейса читалки и проверки запросов (по умолчанию `alloy,echo,fable,onyx,nova,shimmer`).
- **Защита SSRF**: для `INPX_TTS_URL` действуют те же проверки `validate_integration_url` и `NoMetadataDnsResolver`, что и для Silero (локальная сеть, `localhost` и Docker-сети разрешены; адреса облачных метаданных и редиректы запрещены).
- **SSML-настройки Silero**: высота голоса, ручные паузы и словарь ударений Silero для `openai` не используются.

## Переменные окружения

| Переменная INPX Web | Ключ `config.json` | По умолчанию | Назначение |
| --- | --- | --- | --- |
| `INPX_TTS_ENABLED` | `ttsEnabled` | `false` | Включает серверную озвучку только при значении `true` |
| `INPX_TTS_PROVIDER` | `ttsProvider` | `silero` | Провайдер озвучки: `silero` или `openai` |
| `INPX_TTS_URL` | `ttsUrl` | пусто | Базовый URL сервиса (например `http://kokoro:8880` или `http://kokoro:8880/v1`) |
| `INPX_TTS_MODEL` | `ttsModel` | `tts-1` (для `openai`) | Имя модели в запросе `/v1/audio/speech` |
| `INPX_TTS_API_KEY` | `ttsApiKey` | пусто | Необязательный Bearer-токен (`Authorization: Bearer <key>`) |
| `INPX_TTS_VOICES` | `ttsVoices` | `alloy,echo,fable,onyx,nova,shimmer` | Список доступных голосов через запятую |
| `INPX_TTS_CACHE_SIZE_MB` | `ttsCacheSizeMb` | `4096` | Лимит дискового кэша MP3, минимум 64 МБ |
| `INPX_TTS_TIMEOUT_MS` | `ttsTimeoutMs` | `3600000` | Общий таймаут подготовки одного задания, в миллисекундах |

> [!TIP]
> Если в `INPX_TTS_URL` указан суффикс `/v1` (например `http://kokoro:8880/v1`) или полный путь `/v1/audio/speech`, INPX Web корректно нормализует путь и не дублирует `/v1`.

## Примеры подключения

### 1. VoiceStudio

Подходит для self-hosted серверов VoiceStudio с OpenAI-совместимым эндпоинтом `/v1/audio/speech` и пользовательскими голосами:

```yaml
services:
  inpx-web:
    image: aceasket/inpx-web-7z:latest
    environment:
      INPX_TTS_ENABLED: "true"
      INPX_TTS_PROVIDER: "openai"
      INPX_TTS_URL: "http://voicestudio:8000"
      INPX_TTS_MODEL: "tts-1"
      INPX_TTS_API_KEY: "your-voicestudio-token" # необязательно, если авторизация выключена
      INPX_TTS_VOICES: "narrator-ru,narrator-en,alloy"
```

### 2. Kokoro-FastAPI

[Kokoro-FastAPI](https://github.com/remsky/Kokoro-FastAPI) предоставляет быстрый CPU/GPU синтез через `/v1/audio/speech`:

```yaml
services:
  kokoro-tts:
    image: ghcr.io/remsky/kokoro-fastapi-cpu:latest
    restart: unless-stopped
    networks:
      - inpx-tts

  inpx-web:
    image: aceasket/inpx-web-7z:latest
    environment:
      INPX_TTS_ENABLED: "true"
      INPX_TTS_PROVIDER: "openai"
      INPX_TTS_URL: "http://kokoro-tts:8880"
      INPX_TTS_MODEL: "kokoro"
      INPX_TTS_VOICES: "af_heart,af_bella,am_michael,bf_emma,bm_george"
    networks:
      - inpx-tts

networks:
  inpx-tts:
```

### 3. OpenedAI-Speech / Piper-OpenAI

[OpenedAI-Speech](https://github.com/matatonic/openedai-speech) и Piper-обёртки поддерживают лёгкие локальные голоса Piper (включая русские модели вроде `ru_RU-irina-medium`, `ru_RU-dmitri-medium` и `ru_RU-denis-medium`, либо псевдонимы `alloy`, `echo`, `onyx`, заданные в `voice_to_speaker.yaml`):

```yaml
services:
  openedai-speech:
    image: ghcr.io/matatonic/openedai-speech-min:latest
    restart: unless-stopped
    volumes:
      - openedai-voices:/app/voices
      - openedai-config:/app/config
    networks:
      - inpx-tts

  inpx-web:
    image: aceasket/inpx-web-7z:latest
    environment:
      INPX_TTS_ENABLED: "true"
      INPX_TTS_PROVIDER: "openai"
      INPX_TTS_URL: "http://openedai-speech:8000"
      INPX_TTS_MODEL: "tts-1"
      INPX_TTS_VOICES: "alloy,echo,onyx,nova"
    networks:
      - inpx-tts

networks:
  inpx-tts:

volumes:
  openedai-voices:
  openedai-config:
```

### 4. Fish Speech

Для Fish Speech API с OpenAI-совместимым шлюзом укажите адрес сервера, модель и настроенные идентификаторы голосов в `INPX_TTS_VOICES`:

```sh
docker run -d --name inpx-web --network inpx-tts \
  -p 12380:12380 \
  -e INPX_TTS_ENABLED=true \
  -e INPX_TTS_PROVIDER=openai \
  -e INPX_TTS_URL=http://fish-speech:8080 \
  -e INPX_TTS_MODEL=speech-1.5 \
  -e INPX_TTS_API_KEY=your-api-key \
  -e INPX_TTS_VOICES=default,narrator \
  -v /path/to/data:/usr/local/bin/.inpx-web \
  -v /path/to/library:/library:ro \
  aceasket/inpx-web-7z:latest
```

### 5. Облачный OpenAI API

```sh
INPX_TTS_ENABLED=true
INPX_TTS_PROVIDER=openai
INPX_TTS_URL=https://api.openai.com
INPX_TTS_MODEL=tts-1
INPX_TTS_API_KEY=sk-...
INPX_TTS_VOICES=alloy,echo,fable,onyx,nova,shimmer
```

> [!WARNING]
> При использовании облачного API текст выбранного фрагмента или книги отправляется внешнему провайдеру, а синтез целой книги может оказаться платным. Для приватной и бесплатной озвучки рекомендуется self-hosted сервис в локальной сети.

## Диагностика

- Убедитесь, что `INPX_TTS_ENABLED=true`, `INPX_TTS_PROVIDER=openai` и `INPX_TTS_URL` заданы в окружении основного контейнера.
- Проверьте, что сервер возвращает HTTP `200` с `Content-Type: audio/mpeg` (или `audio/mp3` / `application/octet-stream`) на запрос:
  ```sh
  curl -X POST http://127.0.0.1:8880/v1/audio/speech \
    -H "Content-Type: application/json" \
    -d '{"model":"tts-1","input":"Hello world","voice":"alloy","response_format":"mp3"}' \
    --output test.mp3
  ```
- Если используется авторизация, убедитесь, что `INPX_TTS_API_KEY` совпадает с ожидаемым Bearer-токеном сервиса.
- При смене `INPX_TTS_MODEL` или провайдера используется отдельный кэш MP3 и отдельная позиция прослушивания.
