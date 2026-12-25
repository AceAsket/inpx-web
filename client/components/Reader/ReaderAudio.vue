<template>
    <div v-show="visible" class="reader-audio" @keydown.stop>
        <div class="reader-audio-panel">
            <q-btn v-if="browserSpeechAvailable" flat no-caps icon="la la-volume-up" label="Голоса устройства" @click="$emit('use-browser')" />
            <div class="reader-audio-options">
                <label v-if="!recording">Голос
                    <select v-model="speaker" :disabled="busy">
                        <option v-for="voice in voices" :key="voice.id" :value="voice.id">{{ voice.name }}</option>
                    </select>
                </label>
                <label>Скорость
                    <select v-model.number="rate" @change="applyRate">
                        <option v-for="speed in [0.75, 1, 1.25, 1.5, 2]" :key="speed" :value="speed">{{ speed }}×</option>
                    </select>
                </label>
                <label :class="{'reader-audio-volume':!recording}">Громкость
                    <input type="range" min="0" max="1" step="0.05" :value="volume" @input="setVolume($event.target.value)" />
                </label>
            </div>
            <div v-if="!recording" class="reader-audio-mode">
                <label>Озвучка
                    <select v-model="mode" :disabled="busy">
                        <option value="online">Слушать сразу</option>
                        <option value="chapters">По главам</option>
                        <option value="book">Вся книга в MP3</option>
                    </select>
                </label>
                <label v-if="mode !== 'book' && chapters.length">{{ mode === 'online' ? 'Фрагмент' : 'Глава' }}
                    <select v-model.number="chapterIndex" :disabled="busy" @change="changeChapter">
                        <option v-for="chapter in chapters" :key="chapter.index" :value="chapter.index">{{ chapter.index + 1 }}. {{ chapter.title }}</option>
                    </select>
                </label>
            </div>
            <div v-if="!recording" class="reader-audio-links">
                <q-btn v-if="followReady" no-caps dense outline label="Слушать отсюда" :disable="busy" @click="$emit('listen-here')" />
                <q-btn v-if="src && !isPreview && mode !== 'book'" no-caps dense outline label="Читать отсюда" @click="readHere">
                    <q-tooltip>С начала текущего фрагмента</q-tooltip>
                </q-btn>
            </div>
            <q-checkbox v-if="!recording && mode !== 'book'" dense :model-value="followSpeech" label="Следить за озвучкой" @update:model-value="setFollowSpeech" />
            <div class="reader-audio-options">
                <label>Таймер сна
                    <select v-model="sleepChoice" @change="setSleep">
                        <option value="off">Выключен</option><option value="15">15 минут</option>
                        <option value="30">30 минут</option><option value="60">60 минут</option><option value="chapter">{{ recording ? 'Конец файла' : 'Конец главы' }}</option>
                    </select>
                </label>
                <label>После паузы
                    <select v-model.number="rewindSeconds"><option :value="0">Без перемотки</option><option :value="5">Назад на 5 сек</option><option :value="10">Назад на 10 сек</option></select>
                </label>
            </div>
            <p v-if="sleepChoice !== 'off'" class="reader-audio-hint" role="status">
                {{ sleepTimer.kind === 'chapter' ? (recording ? 'Остановится в конце файла' : 'Остановится в конце главы') : `Таймер сна: ${Math.max(0, Math.ceil((sleepTimer.deadline - sleepNow) / 60000))} мин` }}
            </p>
            <details v-if="!recording && supportsOptions" class="reader-audio-tuning">
                <summary>
                    <q-icon name="la la-sliders-h" aria-hidden="true" />
                    <span>Настроить озвучку</span>
                    <q-icon name="la la-angle-down" class="reader-audio-tuning-arrow" aria-hidden="true" />
                </summary>
                <fieldset :disabled="busy">
                    <label>Высота голоса
                        <select v-model="draftOptions.pitch">
                            <option value="x-low">Очень низкая</option><option value="low">Низкая</option>
                            <option value="medium">Обычная</option><option value="high">Высокая</option><option value="x-high">Очень высокая</option>
                        </select>
                    </label>
                    <label v-for="pause in pauseControls" :key="pause.key">{{ pause.label }}
                        <select v-model="draftOptions[pause.key]">
                            <option :value="null">Автоматически</option>
                            <option v-for="ms in pause.values" :key="ms" :value="ms">{{ ms === 0 ? 'Без дополнительной паузы' : `${ms / 1000} сек` }}</option>
                        </select>
                    </label>
                    <label class="reader-audio-dictionary">Словарь произношения
                        <textarea v-model="draftOptions.dictionary" rows="2" maxlength="10000" placeholder="Гермиона = Герми+она" />
                    </label>
                    <p class="reader-audio-hint">
                        Одна замена на строку. Плюс перед гласной задаёт ударение.
                    </p>
                    <p v-if="tuningError" class="reader-audio-error" role="alert">
                        {{ tuningError }}
                    </p>
                    <div class="reader-audio-tuning-actions">
                        <q-btn no-caps outline label="Применить" :disabled="!tuningDirty || !!tuningError" @click="applyTuning" />
                        <q-btn no-caps flat label="Сбросить" @click="resetTuning" />
                    </div>
                    <p class="reader-audio-hint">
                        Применение остановит текущую запись.
                    </p>
                    <label class="reader-audio-dictionary">Текст пробы
                        <textarea v-model="sampleText" rows="2" maxlength="500" />
                    </label>
                    <p class="reader-audio-hint">
                        До 500 символов. Проба учитывает выбранные настройки.
                    </p>
                </fieldset>
            </details>
            <q-btn v-if="!recording && !busy" :disabled="supportsOptions && tuningDirty" class="reader-audio-preview" no-caps outline icon="la la-volume-up" label="Послушать пробу" @click="prepare(true, true)" />
            <p v-if="!recording && !src && !busy && !error" class="reader-audio-hint">
                {{ mode === 'online' ? 'Начните с первого фрагмента — остальные готовятся по ходу чтения.' : mode === 'chapters' ? 'Выбранная глава готовится первой, затем следующая.' : 'Прослушивание начнётся после подготовки всей книги.' }}
            </p>
            <p v-if="!recording && !busy && (!src || isPreview)" class="reader-audio-hint" role="status">
                {{ planLoading ? 'Оцениваем время подготовки…' : estimateText }}
            </p>
            <div v-if="busy" class="reader-audio-status" role="status">
                <q-spinner size="20px" /> {{ state === 'queued' ? `В очереди${queuePosition ? ' · место ' + queuePosition : ''}…` : phase === 'loading' ? (provider === 'openai' ? 'Подключаемся к сервису озвучки…' : 'Загружаем модель Silero…') : `Готовим ${isPreview ? 'пробу голоса' : mode === 'book' ? 'аудиокнигу' : 'фрагмент'} · ${Math.round(progress * 100)}%` }}
                <span v-if="remainingSeconds !== null">Осталось примерно {{ formatTime(remainingSeconds) }}</span>
            </div>
            <progress v-if="busy && state !== 'queued'" :value="progress" max="1" aria-label="Прогресс создания аудио" />
            <p v-if="error" class="reader-audio-error" role="alert">
                {{ error }}
            </p>
            <q-btn v-if="!recording && (!src || isPreview) && !busy" class="reader-audio-start" :disabled="planLoading || (supportsOptions && tuningDirty)" no-caps outline icon="la la-headphones" :label="error ? 'Повторить подготовку' : mode === 'book' ? 'Создать аудиокнигу' : 'Подготовить и слушать'" @click="prepare(false,true)" />
            <audio
                ref="audio" :src="src || undefined" preload="metadata" @durationchange="updateTime"
                @loadedmetadata="restorePosition" @play="onPlay" @playing="followCurrentClip(); goalClock?.sample()" @pause="onPause($event); goalClock?.stop()" @waiting="goalClock?.stop()"
                @timeupdate="onTimeUpdate" @seeked="savePosition(true)" @ended="onEnded" @error="onAudioError"
            />
            <audio ref="preloadAudio" class="reader-audio-preload" :src="nextSrc || undefined" preload="auto" aria-hidden="true" />
            <p v-if="src && !recording" class="reader-audio-hint">
                {{ isPreview ? 'Проба голоса' : mode === 'book' ? 'Вся книга' : `${mode === 'online' ? 'Фрагмент' : 'Глава'} ${activeChapter + 1}/${chapters.length} · ${nextSrc ? 'следующий готов' : nextError || (activeChapter + 1 < chapters.length ? 'следующий готовится…' : 'конец книги')}` }}
            </p>
        </div>
    </div>
</template>

<script>
const {goalClock} = require('./readingGoalClock');
const {defaultSpeechOptions, normalizeSpeechOptions, hasSpeechOptions} = require('../../../shared/speechOptions');
const sleep = require('../../../shared/AudioSleepTimer');
const speechFollow = require('./readerSpeechFollow');
let mediaOwner = null;
const mediaActions = ['play', 'pause', 'seekbackward', 'seekforward', 'seekto', 'stop', 'nexttrack', 'previoustrack'];
const defaultSileroVoices = [
    {id: 'xenia', name: 'Ксения (Xenia)'}, {id: 'kseniya', name: 'Ксения (Kseniya)'},
    {id: 'baya', name: 'Бая'}, {id: 'aidar', name: 'Айдар'}, {id: 'eugene', name: 'Евгений'},
];

export default {
    name: 'ReaderAudio',
    props: {
        bookUid: {type: String, required: true},
        recording: {type: Object, default: null},
        title: {type: String, default: ''},
        author: {type: String, default: ''},
        cover: {type: String, default: ''},
        browserSpeechAvailable: {type: Boolean, default: false},
        followReady: {type: Boolean, default: true},
    },
    emits: ['read-here','listen-here','use-browser','follow-anchor','finished','skip','stop'],
    data() {
        return {
            visible: false, speaker: 'xenia', rate: 1, mode: 'online',
            playing: false, elapsed: 0, duration: 0, volume: 1, objectUrl: '',
            followSpeech: false, followedGeneration: null,
            sleepChoice:'off', sleepTimer:sleep.arm('off'), sleepNow:Date.now(), sleepInterval:null, rewindSeconds:0, pausedAt:0, skipRestoreOnce:false,
            speechOptions: defaultSpeechOptions(), draftOptions: defaultSpeechOptions(), loadedTuningKey: '', engineId: '',
            sampleText: 'Гермиона открыла книгу и устроилась поудобнее. За окном тихо шумел дождь.\n\nКаждая новая история — это путешествие. Послушайте мой голос и выберите удобную скорость чтения.',
            pauseControls: [
                {key: 'sentencePauseMs', label: 'Между предложениями', values: [0, 150, 300, 500, 1000, 2000]},
                {key: 'paragraphPauseMs', label: 'Между абзацами', values: [0, 300, 500, 1000, 2000, 3000, 5000]},
                {key: 'chapterPauseMs', label: 'Между главами', values: [0, 500, 1000, 2000, 3000, 5000, 10000]},
            ],
            state: '', src: '', error: '', jobId: '', generation: 0, consumerId: '',
            pollTimer: null, storageKey: '', lastSaved: 0, pageHideHandler: null,
            serverPosition: {}, positionVariant: '', positionWrite: null, positionConflict: false,
            positionProfileIdentity: '',
            positionBookUid: '',
            chapters: [], chapterIndex: 0, activeChapter: 0, estimate: null, planLoading: false, planGeneration: 0, openAtGeneration: 0,
            isPreview: false, autoPlay: false, nextSrc: '', nextJob: null, nextTimer: null, nextError: '',
            progress: 0, remainingSeconds: null, queuePosition: 0, phase: '',
            provider: 'silero', supportsOptions: true, syncingSpeaker: false,
            voices: defaultSileroVoices.slice(),
        };
    },
    computed: {
        tuningError() { try { normalizeSpeechOptions(this.draftOptions); return ''; } catch (error) { return error.message; } },
        tuningDirty() { try { return JSON.stringify(normalizeSpeechOptions(this.draftOptions)) !== JSON.stringify(this.speechOptions); } catch { return true; } },
        busy() { return this.state === 'queued' || this.state === 'generating' || this.state === 'requesting'; },
        estimateText() {
            if (!this.estimate) return 'Время подготовки пока неизвестно. Короткая проба поможет оценить скорость сервера.';
            const selected = this.chapters[this.chapterIndex];
            const first = this.mode === 'book' ? this.estimate.totalSeconds : Math.ceil((selected?.characters || 1) / this.estimate.charactersPerSecond + this.estimate.warmupSeconds);
            return `Подготовка: примерно ${this.formatTime(first)}${this.estimate.queueSeconds ? ' + очередь ' + this.formatTime(this.estimate.queueSeconds) : ''}. ${this.estimate.measured ? 'По скорости этого сервера.' : 'Предварительная оценка; после пробы станет точнее.'}`;
        },
        profileIdentity() {
            const config = this.$store.state.config || {};
            const settings = this.$store.state.settings || {};
            return [settings.currentUserId || config.currentUserId || '', config.profileAuthorized, settings.profileAccessToken || ''].join(':');
        },
    },
    watch: {
        bookUid() { this.reset(); },
        profileIdentity() { this.reset(); },
        speaker() {
            if (this.syncingSpeaker) { this.syncingSpeaker = false; return; }
            this.clearAudio(); this.loadPlan();
        },
        followReady(ready) {
            this.followedGeneration = null;
            if (ready) this.followCurrentClip();
        },
        mode() { this.clearAudio(); this.chapters = []; this.chapterIndex = 0; this.loadPlan(); },
    },
    mounted() {
        this.goalClock=goalClock(()=>{
            const config=this.$store.state.config || {}, audio=this.$refs.audio;
            return {owner:this.$store.state.settings?.currentUserId || config.currentUserId,uid:this.bookUid,
                ready:!!(!this.recording && this.bookUid && config.profileAuthorized && config.clientApi?.features?.includes('readingGoals') && !this.isPreview && audio && !audio.paused && !audio.ended && audio.readyState>=3)};
        },()=>this.$root.api,'audio');
        this.pageHideHandler = () => this.close();
        window.addEventListener('pagehide', this.pageHideHandler);
    },
    beforeUnmount() {
        this.goalClock?.dispose();
        this.close();
        window.removeEventListener('pagehide', this.pageHideHandler);
    },
    deactivated() { this.goalClock?.stop(); this.close(); },
    methods: {
        syncProviderConfig(source = null) {
            const config = this.$store.state.config || {};
            const provider = String(source?.provider || config.ttsProvider || this.provider || 'silero').trim().toLowerCase() || 'silero';
            const rawVoices = Array.isArray(source?.voices) && source.voices.length
                ? source.voices
                : (Array.isArray(config.ttsVoices) && config.ttsVoices.length ? config.ttsVoices : defaultSileroVoices);
            const voices = rawVoices
                .map(voice => {
                    if (typeof voice === 'string') return {id: voice, name: voice};
                    if (!voice || !voice.id) return null;
                    return {id: String(voice.id), name: String(voice.name || voice.id)};
                })
                .filter(Boolean);
            const nextVoices = voices.length ? voices : defaultSileroVoices.slice();
            const supportsOptions = typeof source?.supportsOptions === 'boolean'
                ? source.supportsOptions
                : (typeof config.ttsSupportsOptions === 'boolean' ? config.ttsSupportsOptions : provider !== 'openai');
            this.provider = provider;
            this.voices = nextVoices;
            this.supportsOptions = supportsOptions;
            if (!nextVoices.some(voice => voice.id === this.speaker)) {
                this.syncingSpeaker = true;
                this.speaker = nextVoices[0].id;
            }
        },
        activeSpeechOptions() {
            return this.supportsOptions ? this.speechOptions : undefined;
        },
        async open(start = false, continuedRate = null) {
            if (this.recording) {
                this.rate = 1;
                this.activeChapter = 0;
                this.chapterIndex = 0;
                this.skipRestoreOnce = false;
                this.visible = true;
                this.storageKey = this.positionKey();
                this.positionProfileIdentity = this.profileIdentity;
                this.positionBookUid = this.bookUid;
                try {
                    const saved = JSON.parse(localStorage.getItem(this.storageKey) || '{}');
                    if ([0.75,1,1.25,1.5,2].includes(saved.rate)) this.rate = saved.rate;
                } catch { /* Optional local position. */ }
                if (continuedRate) this.rate = continuedRate;
                if (this.recording.file && !this.objectUrl) this.objectUrl = URL.createObjectURL(this.recording.file);
                this.autoPlay = start;
                this.error = '';
                this.src = this.objectUrl || this.recording.url;
                return;
            }
            this.syncProviderConfig();
            this.followSpeech = speechFollow.load();
            this.loadTuning();
            this.visible = true;
            if (!this.src && !this.busy) {
                const plan = await this.loadPlan();
                if (start && plan && this.visible && !this.src && !this.busy) await this.prepare(false,true);
            }
        },
        close() {
            this.openAtGeneration++; this.planGeneration++; this.planLoading = false;
            this.disarmSleep(); this.clearAudio(); this.visible = false;
            if (this.objectUrl) URL.revokeObjectURL(this.objectUrl);
            this.objectUrl = '';
        },
        setSleep() {
            clearInterval(this.sleepInterval);
            this.sleepTimer = sleep.arm(this.sleepChoice);
            this.sleepNow = Date.now();
            if (this.sleepTimer.kind === 'time') this.sleepInterval = setInterval(() => this.checkSleep(),1000);
        },
        disarmSleep() {clearInterval(this.sleepInterval); this.sleepInterval = null; this.sleepTimer = sleep.arm('off'); this.sleepChoice = 'off';},
        checkSleep() {
            this.sleepNow = Date.now();
            if (!sleep.expired(this.sleepTimer,this.sleepNow)) return false;
            this.stopForSleep(); return true;
        },
        stopForSleep() {
            this.autoPlay = false;
            if (this.planLoading) { this.planGeneration++; this.planLoading = false; }
            if (this.busy) { this.generation++; this.state = ''; }
            this.$refs.audio?.pause();
            this.savePosition(true);
            this.cancelAudioWork();
            this.disarmSleep();
        },
        onTimeUpdate() {
            this.updateTime();
            if (!this.isPreview && !this.checkSleep()) this.followCurrentClip();
            this.savePosition(false);
        },
        currentClipAnchor() {
            if (this.positionProfileIdentity && this.positionProfileIdentity !== this.profileIdentity) return;
            if (this.positionBookUid && this.positionBookUid !== this.bookUid) return;
            return this.chapters[this.activeChapter]?.anchor;
        },
        readHere() {
            const anchor = this.currentClipAnchor();
            if (!anchor) return;
            this.$refs.audio?.pause(); this.savePosition(true);
            this.$emit('read-here',anchor);
        },
        setFollowSpeech(value) {
            this.followSpeech = value;
            speechFollow.save(value);
            this.followedGeneration = null;
            this.followCurrentClip();
        },
        followCurrentClip() {
            if (!this.visible || !this.followSpeech || !this.followReady || this.mode === 'book' || this.isPreview || this.followedGeneration === this.generation) return;
            const audio = this.$refs.audio;
            if (!this.src || !audio || audio.paused || audio.ended
                || audio.readyState < audio.HAVE_CURRENT_DATA || audio.currentSrc !== audio.src
                || audio.getAttribute('src') !== this.src) return;
            const anchor = this.currentClipAnchor();
            if (!anchor?.textSnippet) return;
            this.followedGeneration = this.generation;
            this.$emit('follow-anchor', anchor);
        },
        async openAt(anchor) {
            const generation = ++this.openAtGeneration;
            this.clearAudio(); this.open();
            if (this.mode === 'book') {this.mode = 'online'; await this.$nextTick();}
            if (generation !== this.openAtGeneration || !this.visible) return;
            const result = await this.loadPlan(anchor);
            if (generation !== this.openAtGeneration || !this.visible || !result || !Number.isInteger(result.startChapter)) return;
            this.chapterIndex = result.startChapter; this.skipRestoreOnce = true;
            await this.prepare(false,true);
        },
        reset() {
            this.close(); this.planGeneration++; this.chapters = []; this.chapterIndex = 0;
            this.estimate = null; this.planLoading = false; this.loadedTuningKey = '';
            this.serverPosition = {}; this.positionVariant = ''; this.positionProfileIdentity = '';
            this.positionBookUid = '';
        },
        tuningKey() {
            const settings = this.$store.state.settings || {}, config = this.$store.state.config || {};
            return `inpx.speech-options.v1:${config.rootPathStatic || '/'}:${settings.currentUserId || config.currentUserId}:${this.bookUid}`;
        },
        loadTuning() {
            const key = this.tuningKey();
            if (this.loadedTuningKey === key) return;
            this.speechOptions = defaultSpeechOptions();
            try { this.speechOptions = normalizeSpeechOptions(JSON.parse(localStorage.getItem(key) || '{}')); } catch { /* Storage is optional. */ }
            this.draftOptions = {...this.speechOptions}; this.loadedTuningKey = key;
        },
        applyTuning() {
            let options;
            try { options = normalizeSpeechOptions(this.draftOptions); } catch (error) { this.fail(error); return; }
            this.clearAudio(); this.speechOptions = options; this.draftOptions = {...options};
            try { localStorage.setItem(this.tuningKey(), JSON.stringify(options)); } catch { /* Storage is optional. */ }
            this.loadPlan();
        },
        resetTuning() { this.draftOptions = defaultSpeechOptions(); this.applyTuning(); },
        formatTime(seconds) {
            seconds = Math.max(1, Math.ceil(seconds));
            if (seconds < 60) return `${seconds} сек`;
            const minutes = Math.ceil(seconds / 60);
            if (minutes < 60) return `${minutes} мин`;
            return `${Math.floor(minutes / 60)} ч ${minutes % 60} мин`;
        },
        positionKey() {
            const settings = this.$store.state.settings || {}, config = this.$store.state.config || {};
            if (this.recording) return 'inpx.recording.' + JSON.stringify([config.rootPathStatic || '/',settings.currentUserId || config.currentUserId,this.bookUid]);
            const key = `inpx.audio.v2:${config.rootPathStatic || '/'}:${settings.currentUserId || config.currentUserId}:${this.bookUid}:${this.speaker}:${this.mode}`;
            const engineKey = this.engineId ? `${key}:engine-v1:${this.engineId}` : key;
            return this.supportsOptions && hasSpeechOptions(this.speechOptions) ? `${engineKey}:speech-v1:${JSON.stringify(this.speechOptions)}` : engineKey;
        },
        audioVariant() { return JSON.stringify([this.engineId, this.speaker, this.mode, this.supportsOptions ? this.speechOptions : null]); },
        async loadPlan(anchor = null) {
            const generation = ++this.planGeneration;
            this.planLoading = true;
            try {
                const result = await this.$root.api.getReaderAudioPlan(this.bookUid, this.mode, anchor);
                if (generation !== this.planGeneration) return;
                this.syncProviderConfig(result);
                this.chapters = result.chapters; this.estimate = result.estimate;
                this.engineId = result.engineId || '';
                const variant = this.audioVariant();
                const position = await this.$root.api.audioPosition(this.bookUid, variant);
                if (generation !== this.planGeneration) return;
                this.positionVariant = variant; this.serverPosition = position.progress || {}; this.positionConflict = false;
                this.positionProfileIdentity = this.profileIdentity;
                this.positionBookUid = this.bookUid;
                if (!this.src && Number.isInteger(this.serverPosition.chapter) && this.serverPosition.chapter < this.chapters.length)
                    this.chapterIndex = this.serverPosition.chapter;
                if (!this.src && this.serverPosition.rate) this.rate = this.serverPosition.rate;
                try {
                    const saved = JSON.parse(localStorage.getItem(this.positionKey()) || '{}');
                    if (!this.serverPosition.revision && !this.src && Number.isInteger(saved.chapter) && saved.chapter >= 0 && saved.chapter < this.chapters.length) this.chapterIndex = saved.chapter;
                    if (!this.serverPosition.revision && !this.src && [0.75, 1, 1.25, 1.5, 2].includes(saved.rate)) this.rate = saved.rate;
                } catch { /* Storage is optional. */ }
                return result;
            } catch (error) { if (generation === this.planGeneration) this.fail(error); }
            finally { if (generation === this.planGeneration) this.planLoading = false; }
        },
        changeChapter() {
            if (this.src && !this.isPreview) {
                this.skipRestoreOnce = true;
                this.prepare(false,true);
            } else this.clearAudio();
        },
        goChapter(index) {
            if (this.recording || this.mode === 'book' || this.isPreview || this.busy || !this.chapters[index]) return;
            this.chapterIndex = index;
            this.skipRestoreOnce = true;
            this.prepare(false,true);
        },
        audioConsumer() {
            if (!this.consumerId)
                this.consumerId = Array.from(crypto.getRandomValues(new Uint8Array(16)), byte => byte.toString(16).padStart(2, '0')).join('');
            return this.consumerId;
        },
        cancelAudioWork() {
            const consumerId = this.consumerId;
            this.consumerId = '';
            this.clearAudioRequests();
            if (consumerId) this.$root.api.cancelReaderAudio(consumerId).catch(() => {});
        },
        clearAudioRequests() {
            clearTimeout(this.pollTimer);
            clearTimeout(this.nextTimer);
            this.nextSrc = ''; this.nextJob = null; this.nextError = '';
            const preload = this.$refs.preloadAudio;
            if (preload?.hasAttribute('src')) { preload.removeAttribute('src'); preload.load(); }
        },
        clearAudio(keepConsumer = false) {
            this.generation++;
            if (keepConsumer) this.clearAudioRequests();
            else this.cancelAudioWork();
            this.savePosition(true);
            const audio = this.$refs.audio;
            if (audio) { audio.pause(); audio.removeAttribute('src'); audio.load(); }
            this.pausedAt = 0;
            this.playing = false; this.elapsed = 0; this.duration = 0;
            this.releaseMediaSession();
            this.src = ''; this.state = ''; this.error = ''; this.jobId = ''; this.storageKey = '';
            this.autoPlay = false;
            this.progress = 0; this.remainingSeconds = null; this.queuePosition = 0; this.phase = '';
        },
        async prepare(preview = false, autoPlay = false, keepConsumer = false) {
            this.clearAudio(keepConsumer);
            const generation = this.generation, consumerId = this.audioConsumer();
            this.isPreview = preview; this.autoPlay = autoPlay;
            this.activeChapter = this.chapterIndex;
            this.storageKey = preview ? '' : this.positionKey();
            this.state = 'requesting';
            try {
                const options = this.activeSpeechOptions();
                const result = preview ? await this.$root.api.previewReaderVoice(this.speaker, options, this.sampleText, consumerId)
                    : await this.$root.api.prepareReaderAudio(this.bookUid, this.speaker, this.mode, this.activeChapter, options, consumerId);
                if (generation === this.generation && consumerId === this.consumerId) this.acceptStatus(result, generation);
            } catch (error) { if (generation === this.generation && consumerId === this.consumerId) this.fail(error); }
        },
        acceptStatus(result, generation) {
            if (typeof result.provider === 'string' && result.provider) this.provider = result.provider.toLowerCase();
            if (typeof result.engineId === 'string' && result.engineId !== this.engineId) {
                this.engineId = result.engineId;
                this.positionVariant = ''; this.serverPosition = {};
                if (!this.isPreview) { this.storageKey = this.positionKey(); this.loadPlan(); }
            }
            this.jobId = result.id;
            this.state = result.state;
            this.error = result.error || '';
            this.progress = result.progress || 0; this.remainingSeconds = result.remainingSeconds ?? null; this.queuePosition = result.queuePosition || 0;
            this.phase = result.phase || '';
            if (result.state === 'ready') { this.src = result.url; return; }
            if (result.state === 'error' || result.state === 'cancelled') return;
            this.pollTimer = setTimeout(() => this.poll(generation), 2000);
        },
        async poll(generation) {
            const consumerId = this.consumerId;
            try {
                const result = await this.$root.api.getReaderAudioStatus(this.jobId);
                if (generation === this.generation && consumerId === this.consumerId) this.acceptStatus(result, generation);
            } catch (error) { if (generation === this.generation && consumerId === this.consumerId) this.fail(error); }
        },
        fail(error) { this.state = 'error'; this.error = error.message || String(error); },
        async prefetchNext(generation) {
            if (this.recording || this.mode === 'book' || this.isPreview || this.nextJob || this.activeChapter + 1 >= this.chapters.length) return;
            const consumerId = this.audioConsumer();
            this.nextJob = {state:'requesting'};
            try {
                const next = await this.$root.api.prepareReaderAudio(this.bookUid, this.speaker, this.mode, this.activeChapter + 1, this.activeSpeechOptions(), consumerId);
                if (generation === this.generation && consumerId === this.consumerId) this.acceptNext(next, generation, consumerId);
            } catch (error) {
                if (generation === this.generation && consumerId === this.consumerId) {
                    this.nextJob = null;
                    this.nextError = `Следующий фрагмент: ${error.message || error}`;
                }
            }
        },
        acceptNext(result, generation, consumerId) {
            this.nextJob = result;
            if (typeof result.engineId === 'string' && result.engineId !== this.engineId) {
                this.nextError = 'Способ расстановки ударений изменился. Откройте плеер заново.';
                return;
            }
            if (result.state === 'ready') { this.nextSrc = result.url; return; }
            if (result.state === 'error') { this.nextError = `Следующий фрагмент: ${result.error}`; return; }
            if (result.state === 'cancelled') return;
            this.nextTimer = setTimeout(async() => {
                try {
                    const next = await this.$root.api.getReaderAudioStatus(result.id);
                    if (generation === this.generation && consumerId === this.consumerId) this.acceptNext(next, generation, consumerId);
                } catch (error) { if (generation === this.generation && consumerId === this.consumerId) this.nextError = `Следующий фрагмент: ${error.message || error}`; }
            }, 2000);
        },
        restorePosition() {
            const audio = this.$refs.audio;
            if (!this.src || !audio || audio.readyState === 0) return;
            this.updateTime();
            try {
                const saved = this.serverPosition.revision ? this.serverPosition : JSON.parse(localStorage.getItem(this.storageKey) || '{}');
                if (!this.skipRestoreOnce && saved.chapter === this.activeChapter && !this.isPreview && Number.isFinite(saved.time) && saved.time >= 0 && saved.time < audio.duration)
                    audio.currentTime = saved.time;
            } catch { /* Storage is optional. */ }
            this.skipRestoreOnce = false;
            this.applyRate();
            if (this.autoPlay) {
                this.autoPlay = false;
                if (!this.isPreview && this.checkSleep()) return;
                this.play();
            }
        },
        savePosition(force) {
            const audio = this.$refs.audio;
            if (this.positionProfileIdentity && this.positionProfileIdentity !== this.profileIdentity) return;
            if (this.positionBookUid && this.positionBookUid !== this.bookUid) return;
            if (!this.storageKey || !this.src || !audio || !Number.isFinite(audio.currentTime)) return;
            // A source change may still dispatch pause/seek events from the previous file.
            if (audio.readyState === 0 || (audio.getAttribute && audio.getAttribute('src') !== this.src)) return;
            if (!force && Date.now() - this.lastSaved < 3000) return;
            this.lastSaved = Date.now();
            const position = {chapter: this.activeChapter, time: audio.currentTime, rate: this.rate};
            try { localStorage.setItem(this.storageKey, JSON.stringify(position)); }
            catch { /* Storage is optional. */ }
            if (!this.positionConflict && this.positionVariant) {
                const uid = this.bookUid, variant = this.positionVariant, identity = this.profileIdentity;
                const previous = this.positionWrite || Promise.resolve();
                this.positionWrite = previous.catch(() => {}).then(async() => {
                    if (uid !== this.bookUid || variant !== this.positionVariant || identity !== this.profileIdentity || this.positionConflict) return;
                    const result = await this.$root.api.audioPosition(uid, variant, {...position, baseRevision: this.serverPosition.revision || 0});
                    if (uid !== this.bookUid || variant !== this.positionVariant || identity !== this.profileIdentity) return;
                    this.serverPosition = result.progress || {};
                    if (this.serverPosition.conflict) {
                        this.positionConflict = true;
                        if (this.$refs.audio) this.$refs.audio.pause();
                        this.error = 'На другом устройстве сохранена новая позиция. Закройте и откройте плеер, чтобы продолжить с неё.';
                    }
                }).catch(() => { this.error = 'Позиция сохранена в браузере. Сервер временно недоступен.'; });
            }
            this.updateMediaPosition();
        },
        applyRate() {
            if (this.$refs.audio) this.$refs.audio.playbackRate = this.rate;
            this.savePosition(true);
        },
        setVolume(value) {
            this.volume = Math.min(1,Math.max(0,Number(value)));
            if (this.$refs.audio) this.$refs.audio.volume = this.volume;
        },
        updateTime() {
            const audio = this.$refs.audio;
            this.duration = Number.isFinite(audio?.duration) ? audio.duration : 0;
            this.elapsed = Number.isFinite(audio?.currentTime) ? audio.currentTime : 0;
        },
        play() {
            const generation = this.generation;
            this.$refs.audio?.play().catch(() => {
                if (generation === this.generation && this.src)
                    this.error = 'Нажмите ▶ в плеере, чтобы начать воспроизведение.';
            });
        },
        toggle() {
            if (!this.src) {
                if (this.recording) this.open(true);
                else if (!this.busy && !this.planLoading && !this.tuningDirty) this.prepare(false,true);
                return;
            }
            if (this.$refs.audio.paused) this.play();
            else this.$refs.audio.pause();
        },
        onPlay() {
            if (!this.isPreview && this.checkSleep()) return;
            this.playing = true;
            if (!this.positionConflict) this.error = '';
            this.prefetchNext(this.generation);
            if (!this.isPreview && this.rewindSeconds && this.pausedAt && Date.now() - this.pausedAt > 10000)
                this.seek(-this.rewindSeconds);
            this.pausedAt = 0;
            if (!('mediaSession' in navigator)) return;
            mediaOwner = this;
            const session = navigator.mediaSession;
            if (typeof MediaMetadata !== 'undefined') session.metadata = new MediaMetadata({
                title: this.title, artist: this.author, album: this.recording ? 'INPX Web' : this.provider === 'openai' ? 'TTS · INPX Web' : 'Silero · INPX Web',
                artwork: this.cover ? [{src: new URL(this.cover, window.location.href).href}] : [],
            });
            const handlers = {
                play: () => this.play(),
                pause: () => this.$refs.audio.pause(),
                seekbackward: details => this.seek(-Number(details.seekOffset || 15)),
                seekforward: details => this.seek(Number(details.seekOffset || 15)),
                seekto: details => { if (Number.isFinite(details.seekTime)) this.seekTo(details.seekTime); },
                stop: () => this.$emit('stop'),
                nexttrack: () => this.$emit('skip',1),
                previoustrack: () => this.$emit('skip',-1),
            };
            for (const action of mediaActions) {
                try { session.setActionHandler(action, handlers[action]); } catch { /* Unsupported action. */ }
            }
            session.playbackState = 'playing';
            this.updateMediaPosition();
        },
        onPause() {
            this.playing = false;
            this.pausedAt = Date.now();
            this.savePosition(true);
            const audio = this.$refs.audio;
            if (audio?.paused && !audio.ended && this.src && audio.currentSrc === audio.src) this.cancelAudioWork();
            if (mediaOwner === this && navigator.mediaSession) navigator.mediaSession.playbackState = 'paused';
        },
        onEnded() {
            this.playing = false;
            if (!this.isPreview && this.checkSleep()) return;
            const stopAtEnd = !this.isPreview && sleep.chapterEnded(this.sleepTimer,this.chapters[this.activeChapter]);
            if (stopAtEnd) {
                this.stopForSleep();
                if (this.activeChapter + 1 < this.chapters.length) {
                    this.chapterIndex = this.activeChapter + 1;
                    this.clearAudio();
                } else this.releaseMediaSession();
                return;
            }
            if (this.$refs.audio) this.$refs.audio.currentTime = 0;
            this.savePosition(true);
            if (!this.recording && this.mode !== 'book' && !this.isPreview && this.activeChapter + 1 < this.chapters.length) {
                this.chapterIndex = this.activeChapter + 1;
                if (typeof this.nextJob?.engineId === 'string' && this.nextJob.engineId !== this.engineId) {
                    this.clearAudio();
                    this.fail(new Error('Способ расстановки ударений изменился. Повторите подготовку аудио.'));
                    return;
                }
                if (this.nextSrc) {
                    clearTimeout(this.nextTimer);
                    const next = this.nextSrc;
                    this.generation++; this.activeChapter = this.chapterIndex;
                    this.nextSrc = ''; this.nextJob = null; this.nextError = ''; this.autoPlay = true;
                    if (next === this.src) this.$refs.audio.load();
                    else this.src = next;
                } else this.prepare(false, true, true);
            } else {
                this.releaseMediaSession();
                if (this.isPreview) this.loadPlan();
                else this.$emit?.('finished');
            }
        },
        seek(offset) { this.seekTo(this.$refs.audio.currentTime + offset); },
        seekTo(time) {
            const audio = this.$refs.audio;
            if (audio && Number.isFinite(audio.duration)) audio.currentTime = Math.max(0, Math.min(audio.duration, time));
            this.updateTime();
            this.savePosition(true);
        },
        updateMediaPosition() {
            const audio = this.$refs.audio;
            if (mediaOwner !== this || !audio || !Number.isFinite(audio.duration) || audio.duration <= 0) return;
            try { navigator.mediaSession.setPositionState({duration: audio.duration, playbackRate: this.rate, position: Math.min(audio.duration, audio.currentTime)}); }
            catch { /* Unsupported position reporting. */ }
        },
        releaseMediaSession() {
            if (mediaOwner !== this || !navigator.mediaSession) return;
            for (const action of mediaActions) {
                try { navigator.mediaSession.setActionHandler(action, null); } catch { /* Unsupported action. */ }
            }
            navigator.mediaSession.metadata = null;
            navigator.mediaSession.playbackState = 'none';
            mediaOwner = null;
        },
        onAudioError() {
            if (!this.src) return;
            this.playing = false;
            this.savePosition(true);
            this.cancelAudioWork();
            this.releaseMediaSession();
            this.src = '';
            this.fail(new Error(this.recording ? 'Не удалось воспроизвести файл. Проверьте формат и поддержку кодека в браузере.' :
                'Не удалось загрузить аудио. Повторите подготовку, чтобы обновить ссылку.'));
        },
    },
};
</script>

<style scoped>
.reader-audio-links { display:flex; flex-wrap:wrap; gap:8px; margin:10px 0; }
.reader-audio-options input {min-width:0;width:100%;accent-color:var(--reader-accent)}
.reader-audio-options { display: grid; grid-template-columns: minmax(0, 1fr) 128px; gap: 10px; margin: 12px 0; }
.reader-audio-options .reader-audio-volume { grid-column:1/-1; grid-template-columns:72px minmax(0,1fr); align-items:center; }
.reader-audio-options label { display: grid; gap: 4px; font-size: 12px; color: var(--reader-muted, inherit); }
.reader-audio-options select { width: 100%; min-width: 0; }
.reader-audio-mode { display: grid; grid-template-columns: minmax(0, 1fr); gap: 8px; margin: 8px 0; }
.reader-audio-mode label { display: grid; grid-template-columns: 68px minmax(0, 1fr); align-items: center; gap: 8px; font-size: 13px; }
.reader-audio-mode select { width: 100%; min-width: 0; }
.reader-audio-preview, .reader-audio-start { width: 100%; min-height: 40px; font-size: 13px; }
.reader-audio-preview { margin-top: 4px; }
.reader-audio-start { background: var(--reader-accent-soft); font-weight: 600; }
.reader-audio-tuning { margin: 8px 0; font-size: 13px; }
.reader-audio-tuning summary {
    display: flex; align-items: center; gap: 8px; min-height: 44px; padding: 8px 12px;
    box-sizing: border-box; border: 1px solid var(--reader-border, currentColor); border-radius: 8px;
    background: var(--reader-surface-2, inherit); font-weight: 600; cursor: pointer; list-style: none;
}
.reader-audio-tuning summary::-webkit-details-marker { display: none; }
.reader-audio-tuning summary:hover { border-color: var(--reader-accent, currentColor); }
.reader-audio-tuning summary:focus-visible { outline: 2px solid var(--reader-accent, currentColor); outline-offset: 2px; }
.reader-audio-tuning summary i { font-size: 18px; }
.reader-audio-tuning-arrow { margin-left: auto; }
.reader-audio-tuning[open] .reader-audio-tuning-arrow { transform: rotate(180deg); }
.reader-audio-tuning fieldset { border: 0; padding: 12px 0 4px; margin: 0; display: grid; gap: 8px; min-width: 0; }
.reader-audio-tuning label { display: grid; grid-template-columns: minmax(0, 1fr) minmax(112px, 148px); align-items: center; gap: 8px; }
.reader-audio-tuning select { width: 100%; min-width: 0; }
.reader-audio-options select, .reader-audio-mode select, .reader-audio-tuning select, .reader-audio-tuning textarea {
    box-sizing: border-box;
    color: var(--reader-text, inherit); background: var(--reader-surface, inherit);
    border: 1px solid var(--reader-border, currentColor); border-radius: 6px; padding: 7px 8px; min-height: 38px;
}
.reader-audio select:focus-visible, .reader-audio textarea:focus-visible { outline: 2px solid var(--reader-accent, currentColor); outline-offset: 1px; }
.reader-audio-tuning .reader-audio-dictionary { display: grid; grid-template-columns: minmax(0, 1fr); gap: 4px; }
.reader-audio-tuning textarea { width: 100%; resize: vertical; box-sizing: border-box; }
.reader-audio-tuning-actions { display: flex; flex-wrap: wrap; gap: 6px; }
.reader-audio-tuning fieldset .reader-audio-hint { margin: 0; }
.reader-audio progress { width: 100%; accent-color: var(--reader-accent); }
.reader-audio-preload { display: none; }
.reader-audio-hint { font-size: 12px; line-height: 1.5; margin: 8px 0; opacity: .8; }
.reader-audio-error { font-size: 13px; color: #c62828; }
.reader-audio-status { display: flex; align-items: center; gap: 8px; padding: 8px 0; font-size: 13px; }
.reader-audio audio { width: 100%; margin-top: 8px; }
</style>
