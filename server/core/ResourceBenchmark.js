const fs = require('fs-extra');
const path = require('path');
const crypto = require('crypto');
const policy = require('./ResourcePolicy');
const runtime = require('./ResourceRuntime');
const {writeFileAtomic} = require('./FilePersistence');
const ZipReader = require('./ZipReader');
const {getEnabledLibrarySources} = require('./LibrarySources');

const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
// Nearest-rank avoids hiding a slow sample when only a few probes fit in a run.
const percentile = (items, p = 0.95) => items.length ? items.slice().sort((a,b) => a-b)[Math.max(0, Math.ceil(items.length * p) - 1)] : null;
const median = items => {
    if (!items.length) return null;
    const sorted = items.slice().sort((a,b) => a-b), middle = Math.floor(sorted.length / 2);
    return sorted.length % 2 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2;
};
const criteria = Object.freeze({probeP95Ms:100, probeTimeoutMs:250, timerLagP95Ms:100, memoryRatio:0.85, minProbeSamples:5,
    performanceRatio:0.75, minGainRatio:0.15, minGainMs:20, requiredWins:5});
const memoryValue = value => Number.isFinite(value) && value >= 0;
const memorySample = machine => memoryValue(machine.memoryUsed) && Number.isFinite(machine.memoryLimit) && machine.memoryLimit > 0;
const lowMemoryReserve = machine => memoryValue(machine.memoryAvailable) && machine.memoryAvailable < 128 * 1024 * 1024;
const tasksPerStage = total => Number.isFinite(total) ? Math.max(6, total) : 12;

function customProfile(limits, settings) {
    const maximum = settings.hardMax;
    if (!limits || typeof limits !== 'object') throw new Error('Укажите свои значения параллельности');
    const result = {};
    for (const name of ['total', 'images', 'reviews', 'conversions']) {
        const value = limits[name];
        if (!Number.isInteger(value) || value < 1 || value > maximum)
            throw new Error(`Параллельность ${name}: укажите целое число от 1 до ${maximum}`);
        if (name !== 'total' && value > result.total)
            throw new Error('Лимит отдельного вида задач не должен превышать общий лимит');
        result[name] = value;
    }
    if (limits.background !== undefined && (!Number.isInteger(limits.background) || limits.background < 1 || limits.background > result.total))
        throw new Error('Лимит фоновых задач должен быть целым числом в пределах общего лимита');
    result.background = limits.background ?? Math.min(settings.limits.background, result.total);
    return {id:'custom', name:'Свои значения', limits:result};
}

// Match the native decision thresholds. A short run is enough to report
// measurements, but not to claim that a faster preset wins consistently.
function sustainedLead(candidate, alternatives) {
    const beats = (a,b) => Number.isFinite(a) && a>0 && Number.isFinite(b)
        && b-a >= Math.max(criteria.minGainMs, b*criteria.minGainRatio);
    const valid = row => row.roundTimesMs?.length >= 6 && row.roundTimesMs.slice(0,6).every(ms=>Number.isFinite(ms) && ms>0);
    if (!valid(candidate) || !alternatives.length || alternatives.some(other => !valid(other)
        || candidate.tasksPerPass !== other.tasksPerPass || !beats(candidate.elapsedMs,other.elapsedMs))) return false;
    return candidate.roundTimesMs.slice(0,6).filter((ms,i) => alternatives.every(r=>beats(ms,r.roundTimesMs[i]))).length >= criteria.requiredWins;
}

function recommend(rows, automatic) {
    const safe = rows.filter(row => row.completed && ['elapsedMs','probeP95Ms','timerLagP95Ms','memoryRatio'].every(key => memoryValue(row[key]))
        && row.probeSamples >= criteria.minProbeSamples && row.probeP95Ms < criteria.probeP95Ms
        && row.timerLagP95Ms < criteria.timerLagP95Ms && row.memoryRatio < criteria.memoryRatio
        && row.probeTimeouts === 0 && row.probeFailures === 0);
    const [economy,balanced,performance] = ['economy','balanced','performance'].map(profile => safe.find(row => row.profile === profile));
    if (performance && performance.memoryRatio <= criteria.performanceRatio && rows.length === 3
        && sustainedLead(performance, rows.filter(r=>r.profile !== 'performance')))
        return {profile:'performance', measured:true, reason:'Устойчивое ускорение с запасом памяти не менее 25%.'};
    if (balanced && !(economy && sustainedLead(economy,[balanced])))
        return {profile:'balanced', measured:true, reason:'Сбалансированный режим прошёл проверку. У других режимов нет подтверждённого преимущества с запасом памяти.'};
    if (economy) return {profile:'economy', measured:true, reason:balanced
        ? 'Бережный режим стабильно быстрее сбалансированного.' : 'Бережный режим прошёл доступные проверки отклика и памяти.'};
    return {profile:automatic, measured:false, reason:'Для выбора профиля недостаточно устойчивых замеров с запасом памяти.'};
}

class ResourceBenchmark {
    constructor(config, options = {}) {
        this.config = config;
        this.runtime = options.runtime || runtime;
        this.hardware = options.hardware || policy.hardware;
        this.probe = options.probe || (async() => {});
        this.prepare = options.prepare || this.prepareFixtures.bind(this);
        this.job = null; this.controller = null; this.last = null; this.loaded = false;
        this.probeInFlight = null;
        this.resultFile = path.join(config.dataDir, 'resource-benchmark.json');
    }

    sources() {
        return getEnabledLibrarySources(this.config).filter(source => !source.remote && source.libDir);
    }

    async snapshot() {
        if (!this.loaded) {
            this.loaded = true;
            try {
                const stat = await fs.stat(this.resultFile);
                if (stat.size <= 256 * 1024) {
                    const result = await fs.readJson(this.resultFile);
                    if ([1,2].includes(result.schema) && Array.isArray(result.rows) && result.rows.length <= 3
                        && this.runtime.settings.profiles.some(item => item.id === result.recommendation?.profile)) this.last = result;
                }
            } catch (_) { /* No saved result on first launch. */ }
        }
        const machine = this.hardware(), settings = this.runtime.settings;
        const source = this.sources().find(item => item.id === this.last?.source?.id);
        const stale = !!this.last && (!source || this.last.fingerprint !== policy.fingerprint(this.config, settings, machine, source));
        const legacy = !!this.last && this.last.schema !== 2;
        return {settings, machine, runtime:this.runtime.snapshot(), benchmarkSampleSize:tasksPerStage(settings.profiles.find(p=>p.id==='unlimited')?.limits.total),
            sources:this.sources().map(({id, name}) => ({id, name})), job:this.job,
            report:this.last ? {...this.last, stale, legacy} : null,
            recommendation:!stale && !legacy && this.last ? this.last.recommendation : {profile:settings.automatic, measured:false,
                reason:stale ? 'Параметры окружения изменились. Повторите проверку.'
                    : legacy ? 'Сохранён результат прежней методики. Повторите проверку для оценки отклика.'
                    : 'Предварительная оценка по CPU и памяти. Для уточнения запустите проверку.'}};
    }

    async start(options = {}) {
        if (!this.runtime.settings.benchmarkEnabled) throw new Error('Проверка отключена параметром INPX_RESOURCE_BENCH_ENABLED');
        if (this.controller) throw new Error('Проверка производительности уже выполняется');
        const sources = this.sources();
        const source = options.sourceId ? sources.find(item => item.id === options.sourceId) : sources[0];
        if (!source) throw new Error('Выберите доступный источник библиотеки');
        const mode = options.mode || 'compare';
        if (!['compare', 'custom', 'profile'].includes(mode)) throw new Error('Неизвестный режим проверки');
        const selected = mode === 'profile' ? this.runtime.settings.profiles.find(item => item.id === options.profileId) : null;
        if (mode === 'profile' && !selected) throw new Error('Выберите стандартный профиль для проверки');
        const candidates = mode === 'custom' ? [customProfile(options.limits, this.runtime.settings)]
            : mode === 'profile' ? [selected] : this.runtime.settings.profiles.filter(p=>p.id !== 'unlimited');
        this.lastError = null;
        this.controller = new AbortController();
        require('events').setMaxListeners(64, this.controller.signal);
        this.job = {id:crypto.randomBytes(12).toString('hex'), state:'running', progress:0, stage:'Подготовка тестовых файлов',
            startedAt:new Date().toISOString(), sourceName:source.name, mode, candidates:candidates.map(item => ({...item, limits:{...item.limits}}))};
        const signal = this.controller.signal;
        this.completion = this.execute(source, signal, candidates, mode).catch(error => {
            this.lastError = error;
            const logger = new (require('./AppLogger'))();
            if (logger.inited && !signal.aborted) logger.log(LM_WARN, `resource benchmark ${error.code || 'failed'}: ${String(error.message).slice(0, 2000)}`);
            this.job.state = error.code === 'BENCHMARK_PROBE_FAILED' ? 'failed' : signal.aborted ? (this.stopReason || 'cancelled') : 'failed';
            this.job.message = error.code === 'BENCHMARK_PROBE_FAILED' ? 'Проверка остановлена: каталог недоступен. Проверьте состояние сервера.'
                : signal.aborted ? (this.stopReason === 'timed-out' ? 'Проверка остановлена по лимиту времени'
                : this.stopReason === 'memory-pressure' ? 'Проверка остановлена из-за нагрузки на память' : 'Проверка отменена')
                : 'Не удалось завершить проверку. Действующие настройки не изменены.';
            this.job.errorCode = error.code || 'BENCHMARK_FAILED';
        }).finally(() => {this.job.finishedAt = new Date().toISOString(); this.controller = null;});
        return {job:{...this.job}};
    }

    cancel() {
        if (this.controller) {this.stopReason = 'cancelled'; this.job.state = 'cancelling'; this.controller.abort();}
        return {job:this.job};
    }

    async prepareFixtures(directory, source) {
        const image = require('./ImageUtils'), converter = require('./BookConverter');
        const jxl = require('./benchmarkFixture');
        const input = path.join(directory, 'fixture.fb2'), archive = path.join(directory, 'fixture.7z');
        await fs.writeFile(input, '<?xml version="1.0" encoding="UTF-8"?>\n<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0"><description><title-info><genre>sf</genre><author><nickname>INPX</nickname></author><book-title>Проверка производительности</book-title><lang>ru</lang></title-info><document-info><author><nickname>INPX</nickname></author><date>2026-10-28</date><id>inpx-benchmark</id><version>1</version></document-info></description><body><section><title><p>Тест</p></title>'
            + '<p>Короткий текст для проверки конвертации и обработки файлов.</p>'.repeat(500) + '</section></body></FictionBook>');
        const stages = [], coverage = [], warnings = [];
        const add = async(name, task) => {
            try {await task('warmup'); stages.push({name, task}); coverage.push(name);}
            catch (error) {
                if (error.code === 'ABORT_ERR') throw error;
                const logger = new (require('./AppLogger'))();
                if (logger.inited) logger.log(LM_WARN, `resource benchmark ${name}: ${String(error.message).slice(0, 2000)}`);
                warnings.push(`${name}: инструмент недоступен или тест не выполнен`);
            }
        };
        await add('Изображения', async() => {await image.jxlToPng(jxl, directory, [], this.config.converterPaths);});
        try {
            await new ZipReader(this.config).run7z(['a', '-t7z', '-mmt=1', '-y', archive, input]);
            await add('Архивы', async() => {
                const reader = new ZipReader({...this.config, resourceMaxOutputBytes:8 * 1024 * 1024});
                try {await reader.open(archive, false); await reader.extractToBuf('fixture.fb2');}
                finally {await reader.close();}
            });
        } catch (error) {
            if (error.code === 'ABORT_ERR') throw error;
            warnings.push('Архивы: 7-Zip недоступен или тест не выполнен');
        }
        if (this.config.conversionEnabled !== false) await add('Конвертация EPUB', async id => {
            const outputFile = path.join(directory, `converted-${id}.epub`);
            try {await converter.convert({inputFile:input, outputFile, format:'epub', sourceFileName:'fixture.fb2', converterPaths:this.config.converterPaths});}
            finally {await fs.remove(outputFile);}
        });
        else warnings.push('Конвертация EPUB отключена в этом запуске');

        // Only bounded reads of existing, regular files in the selected source.
        // Repeated reads may hit OS/NAS caches; no claim of a cold-storage test.
        const samples = [];
        try {
            const listing = await fs.opendir(source.libDir);
            let inspected = 0;
            for await (const item of listing) {
                if (item.isFile() && /\.(7z|zip|fb2|epub)$/i.test(item.name)) samples.push(path.join(source.libDir, item.name));
                if (samples.length >= 2 || ++inspected >= 256) break;
            }
            if (samples.length) stages.push({name:'Хранилище', task:() => this.runtime.run(async() => {
                for (const file of samples) {
                    const handle = await fs.promises.open(file, 'r');
                    try {
                        const stat = await handle.stat(), buffer = Buffer.alloc(128 * 1024);
                        for (const position of [0, Math.floor(stat.size / 2)]) await handle.read(buffer, 0, buffer.length, position);
                    } finally {await handle.close();}
                }
            }, {kind:'reviews'})});
        } catch (_) { /* A missing/offline source is reported as unmeasured. */ }
        if (samples.length) coverage.push('Хранилище');
        else warnings.push('Хранилище не измерено: подходящие файлы не найдены или источник недоступен');
        warnings.push('Повторные чтения могут использовать кэш ОС и NAS. Silero в отдельном контейнере не измеряется.');
        return {stages, coverage, warnings};
    }

    async measure(profile, stages, signal) {
        const start = Date.now(), probes = [], lags = [];
        const before = this.hardware(), cpuBefore = process.cpuUsage();
        let peakMemory = memoryValue(before.memoryUsed) ? before.memoryUsed : null, memoryRatio = 0, memoryMeasured = memorySample(before);
        let stopped = false, otherWork = false, probeError = null;
        let probeTimeouts = 0, probeFailures = 0;
        let peakRss = 0, peakHeap = 0;
        const sample = () => {
            const machine = this.hardware(), memory = process.memoryUsage();
            if (memoryValue(machine.memoryUsed)) peakMemory = Math.max(peakMemory ?? 0, machine.memoryUsed);
            peakRss = Math.max(peakRss, memory.rss); peakHeap = Math.max(peakHeap, memory.heapUsed);
            memoryMeasured &&= memorySample(machine);
            if (memorySample(machine)) memoryRatio = Math.max(memoryRatio, machine.memoryUsed / machine.memoryLimit);
            const containerCpu = machine.memoryScope === 'cgroup' && Number.isFinite(machine.cpuUsageUs) && Number.isFinite(before.cpuUsageUs);
            const usage = process.cpuUsage(cpuBefore);
            const cpuTimeMs = containerCpu ? Math.max(0, machine.cpuUsageUs - before.cpuUsageUs) / 1000 : (usage.user + usage.system) / 1000;
            const cpuPercent = 100 * cpuTimeMs / Math.max(1, Date.now() - start);
            const metrics = {memoryUsed:machine.memoryUsed, peakMemory,
                memoryDelta:memoryValue(peakMemory) && memoryValue(before.memoryUsed) ? Math.max(0, peakMemory - before.memoryUsed) : null,
                rss:memory.rss, peakRss, heapUsed:memory.heapUsed, peakHeap, cpuTimeMs, cpuPercent,
                cpuQuotaPercent:cpuPercent / machine.cpu, cpuScope:containerCpu ? 'cgroup' : 'process'};
            if (this.job) this.job.sample = metrics;
            return {machine, metrics};
        };
        sample();
        const sampling = (async() => {
            while (!stopped) {
                const due = Date.now() + 50; await delay(50);
                if (stopped) break;
                const began = Date.now(); lags.push(Math.max(0, began - due));
                let probeTimer;
                try {
                    // A timed-out query cannot be cancelled in Jemba. Keep one
                    // outstanding probe across all candidates instead of piling
                    // up database work every 50 ms behind a slow operation.
                    if (!this.probeInFlight) {
                        this.probeStartedAt = Date.now();
                        const pending = Promise.resolve().then(() => this.probe());
                        this.probeInFlight = pending;
                        const clear = () => {if (this.probeInFlight === pending) this.probeInFlight = null;};
                        pending.then(clear, clear);
                    }
                    const probeStartedAt = this.probeStartedAt;
                    await Promise.race([this.probeInFlight, new Promise((resolve, reject) => {
                        probeTimer = setTimeout(() => reject(Object.assign(new Error('Probe timeout'), {code:'BENCHMARK_PROBE_TIMEOUT'})), criteria.probeTimeoutMs);
                    })]);
                    probes.push(Date.now() - probeStartedAt);
                } catch (error) {
                    probes.push(Date.now() - this.probeStartedAt);
                    if (error.code === 'BENCHMARK_PROBE_TIMEOUT') probeTimeouts++;
                    else probeFailures++;
                    if (error.code !== 'BENCHMARK_PROBE_TIMEOUT') {
                        probeError = Object.assign(new Error('Catalog probe failed'), {code:'BENCHMARK_PROBE_FAILED', cause:error});
                        this.controller?.abort();
                    }
                }
                finally {clearTimeout(probeTimer);}
                const {machine} = sample();
                const load = this.runtime.snapshot();
                otherWork ||= load.foreground + load.background > 0;
                if ((machine.memoryScope !== 'host' && memoryRatio >= 0.9) || lowMemoryReserve(machine)) {
                    this.stopReason = 'memory-pressure'; this.job.state = 'cancelling'; this.controller.abort();
                }
            }
        })();
        const rounds = [];
        try {
            for (let round = 0; round < 12; round++) {
                const before = Date.now();
                const jobs = stages.flatMap(stage => Array.from({length:tasksPerStage(profile.limits.total)}, (_, n) => () => stage.task(`${profile.id}-${round}-${n}`)));
                const settled = await this.runtime.withBenchmark(profile.limits, signal, () => Promise.allSettled(jobs.map(task => task())));
                const failure = settled.find(item => item.status === 'rejected');
                if (failure) throw failure.reason;
                rounds.push(Date.now() - before);
                if (round >= 1 && Date.now() - start >= 400 && probes.length >= 5) break;
            }
            if (signal.aborted) throw Object.assign(new Error('Cancelled'), {code:'ABORT_ERR'});
        } catch (error) {throw probeError || error;}
        finally {stopped = true; await sampling;}
        if (probeError) throw probeError;
        const {metrics} = sample();
        return {profile:profile.id, limits:profile.limits, completed:true, elapsedMs:median(rounds.slice(1)),
            roundTimesMs:rounds.slice(1), memoryAfter:metrics.memoryUsed,
            rounds:rounds.length, totalDurationMs:Date.now() - start, tasksPerStage:tasksPerStage(profile.limits.total),
            tasksPerPass:stages.length * tasksPerStage(profile.limits.total), memoryBefore:before.memoryUsed, memoryScope:before.memoryScope,
            firstPassMs:rounds[0], repeatPassMs:rounds[1], probeP95Ms:percentile(probes), probeSamples:probes.length,
            probeTimeouts, probeFailures, probeSuccessfulSamples:probes.length - probeTimeouts - probeFailures,
            timerLagP95Ms:percentile(lags), ...metrics, memoryRatio:memoryMeasured ? memoryRatio : null, otherWork};
    }

    async execute(source, signal, candidates = this.runtime.settings.profiles.filter(p=>p.id !== 'unlimited'), mode = 'compare') {
        this.stopReason = '';
        const settings = this.runtime.settings, machine = this.hardware();
        if ((machine.memoryScope !== 'host' && memorySample(machine) && machine.memoryUsed / machine.memoryLimit >= 0.85)
            || lowMemoryReserve(machine)) {
            this.stopReason = 'memory-pressure'; this.controller.abort();
            throw Object.assign(new Error('Insufficient memory reserve'), {code:'ABORT_ERR'});
        }
        const busyAtStart = this.runtime.snapshot().active > 0;
        const root = this.config.tempDir || path.join(this.config.dataDir, 'tmp');
        await fs.ensureDir(root);
        const directory = await fs.mkdtemp(path.join(root, 'resource-benchmark-'));
        const timer = setTimeout(() => {this.stopReason = 'timed-out'; this.job.state = 'cancelling'; this.controller?.abort();}, settings.benchmarkTimeoutMs);
        try {
            const fixtures = await this.runtime.withBenchmark(settings.profiles[0].limits, signal, () => this.prepare(directory, source));
            if (!fixtures.stages.length) throw new Error('No available benchmark stages');
            const rows = [];
            for (const [index, profile] of candidates.entries()) {
                if (signal.aborted) throw Object.assign(new Error('Cancelled'), {code:'ABORT_ERR'});
                this.job.stage = profile.name; this.job.progress = index / candidates.length;
                try {rows.push(await this.measure(profile, fixtures.stages, signal));}
                catch (error) {
                    if (signal.aborted) throw error;
                    rows.push({profile:profile.id, limits:profile.limits, completed:false, errorCode:error.code || 'TASK_FAILED'});
                    fixtures.warnings.push(`${profile.name}: тестовые задачи завершились с ошибкой; профиль не рекомендуется.`);
                }
            }
            if (!rows.some(row => row.completed)) throw new Error('No completed benchmark profiles');
            const recommendation = recommend(rows, settings.automatic);
            if (mode !== 'compare') {
                recommendation.profile = settings.automatic; recommendation.measured = false;
                recommendation.reason = 'Проверен один набор лимитов. Для выбора режима сравните три стандартных профиля; оценка этого набора приведена в результате.';
            }
            if (mode === 'compare' && fixtures.coverage.filter(item => item !== 'Хранилище').length < 2) {
                recommendation.profile = settings.automatic; recommendation.measured = false;
                recommendation.reason = 'Для сравнения профилей недостаточно доступных конвертеров. Предложен профиль по ресурсам.';
            }
            const full = ['cgroup','container'].includes(machine.memoryScope) && fixtures.coverage.includes('Хранилище')
                && fixtures.coverage.filter(item => item !== 'Хранилище').length >= 2 && !busyAtStart && !rows.some(row => row.otherWork);
            if (!full) {
                recommendation.measured = false;
                recommendation.reason += ' Оценка предварительная: не все ресурсы измерены либо присутствовала другая нагрузка.';
            }
            if (!full && recommendation.profile === 'performance') recommendation.profile = settings.automatic;
            const report = {schema:2, mode, criteria, measuredAt:new Date().toISOString(), source:{id:source.id, name:source.name},
                fingerprint:policy.fingerprint(this.config, settings, machine, source), machine, rows,
                coverage:fixtures.coverage, warnings:fixtures.warnings, confidence:full ? 'measured' : 'partial', recommendation};
            await writeFileAtomic(this.resultFile, JSON.stringify(report));
            this.last = report; this.loaded = true;
            this.job.state = 'completed'; this.job.stage = 'Проверка завершена'; this.job.progress = 1;
        } finally {
            clearTimeout(timer);
            await fs.remove(directory);
        }
    }
}

module.exports = {ResourceBenchmark, recommend, percentile, median, customProfile, criteria};
