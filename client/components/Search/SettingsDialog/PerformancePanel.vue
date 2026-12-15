<template>
    <section class="performance-panel">
        <div v-if="error" class="text-negative" role="alert">{{ error }}</div>
        <div class="performance-active" data-testid="performance-active">
            <template v-if="info">
                <div class="performance-server-profile">
                    <label for="performance-server-profile">Режим сервера</label>
                    <select id="performance-server-profile" :value="profileDraft ? 'custom' : info.settings.requested || info.settings.selected"
                        :disabled="busy" @change="setServerProfile($event.target.value, $event.target)">
                        <option value="auto">Автоматический ({{ profileName(info.settings.automatic) }})</option>
                        <option v-for="profile in info.settings.profiles" :key="profile.id" :value="profile.id">{{ profile.name }}</option>
                        <option v-if="info.settings.customLimits !== undefined" value="custom">Свой режим</option>
                    </select>
                </div>
                <div v-if="info.indexMemory" class="performance-server-profile">
                    <label for="performance-index-memory">Экономия памяти при индексации</label>
                    <select id="performance-index-memory" :value="memoryChoice"
                        :disabled="busy || info.indexMemory.locked" aria-describedby="performance-memory-note"
                        @change="setIndexMemory($event.target.value, $event.target)">
                        <option value="auto">По профилю ({{ info.indexMemory.byProfile ? 'включена' : 'выключена' }})</option>
                        <option value="on">Включена</option>
                        <option value="off">Выключена</option>
                    </select>
                </div>
                <span>В работе <b>{{ info.runtime.active }}</b> · в очереди <b>{{ info.runtime.queued }}</b></span>
            </template>
            <q-btn flat dense round icon="la la-sync" aria-label="Обновить показатели производительности" :disable="busy" @click="refresh" />
        </div>
        <template v-if="info">
            <section class="performance-editor" :aria-label="profileDraft ? 'Свой режим' : 'Действующие лимиты'"
                :data-testid="profileDraft ? 'custom-profile-editor' : 'active-limits'">
                <div class="performance-editor-title">
                    <b>{{ profileDraft ? 'Свой режим' : 'Действующие лимиты' }}</b>
                    <span v-if="profileDraft" class="performance-muted">Максимум на сервере · {{ info.settings.hardMax }}</span>
                    <q-btn v-else-if="info.settings.selected === 'custom'" flat dense no-caps color="primary" label="Изменить лимиты" :disable="busy" @click="editProfile" />
                </div>
                <div class="performance-editor-fields">
                    <div v-for="field in profileFields" :key="field.key" class="performance-limit" :data-limit="field.key">
                        <span class="performance-limit-label">
                            {{ field.label }}
                            <q-icon v-if="limitSource(field)" name="la la-lock" size="14px" :title="limitSource(field)" />
                        </span>
                        <input v-if="profileDraft" type="number" step="1" min="1" :aria-label="field.label"
                            :max="field.key === 'total' ? info.settings.hardMax : profileLimits.total"
                            :value="profileLimits[field.key]" :disabled="busy || !!limitSource(field)"
                            @input="profileDraft[field.key] = $event.target.value === '' ? '' : $event.target.valueAsNumber">
                        <b v-else :aria-label="limitLabel(info.settings.limits[field.key])">{{ compactLimit(info.settings.limits[field.key]) }}</b>
                    </div>
                </div>
                <div v-for="field in fixedLimits" :key="field.key" class="performance-fixed">
                    <span>{{ field.label }} · {{ limitSource(field) }} · {{ info.settings.overrides[field.key] }}</span>
                    <q-btn v-if="canClearLimit(field)" flat dense no-caps color="primary" label="Вернуть по профилю"
                        :aria-label="'Вернуть по профилю · ' + field.label" :disable="busy || running" @click="clearLimit(field)" />
                </div>
                <p v-if="profileError" class="text-negative" role="alert">{{ profileError }}</p>
                <div v-if="profileDraft" class="performance-actions">
                    <q-btn no-caps color="primary" label="Сохранить и включить" :disable="busy || running || !!profileError" @click="saveProfile" />
                    <q-btn v-if="info.settings.benchmarkEnabled && sourceId && info.databaseCache?.available !== false" no-caps outline color="primary"
                        label="Проверить без сохранения" :disable="busy || running || !!profileError" @click="testProfile" />
                    <q-btn no-caps flat label="Отмена" :disable="busy" @click="profileDraft = null" />
                </div>
            </section>
            <div v-if="info.indexMemory" id="performance-memory-note" class="performance-memory performance-muted" role="status">
                <span v-if="info.settings.requested === 'auto'">
                    По числу ядер и объёму памяти выбран режим «{{ profileName(info.settings.selected) }}».
                </span>
                <b>Сейчас экономия памяти {{ info.indexMemory.active ? 'включена' : 'выключена' }}.</b>
                <span v-if="info.indexMemory.locked"> Режим задан через <code>INPX_LOW_MEMORY_MODE</code>.</span>
                <span v-if="info.indexMemory.active !== info.indexMemory.next">
                    Новый режим применится при следующей индексации или перезапуске сервера.
                </span>
                <span v-if="info.indexMemory.active"> Кэши освобождаются через 1–2 минуты простоя, файлы базы закрываются через 5–6 минут.</span>
                <span v-else-if="info.settings.selected === 'balanced'"> В сбалансированном режиме сервер освобождает кэши и закрывает файлы базы после 20 минут простоя.</span>
            </div>
            <details class="performance-details">
                <summary>Ресурсы и лимиты</summary>
                <q-btn v-if="info.settings.storedProfile" flat dense no-caps color="primary" label="Вернуть режим из настроек запуска"
                    :disable="busy" @click="setServerProfile(null)" />
                <div class="performance-stats">
                    <span>CPU, ядер <b>{{ cores(cpuPercent) }} / {{ number(info.machine.cpu) }}</b></span>
                    <span>Память <b>{{ bytes(info.machine.memoryUsed) }} / {{ bytes(info.machine.memoryLimit) }}</b></span>
                    <span v-if="info.processMemory">RSS {{ info.settings.native ? 'Rust' : 'Node' }} <b>{{ bytes(info.processMemory.rss) }}</b></span>
                    <span v-if="info.settings.native && info.databaseCache?.available">Кэш каталога <b>{{ bytes(info.databaseCache.readCacheBytes) }}</b></span>
                    <span v-if="info.databaseCache?.workerHeapUsed">Heap каталога <b>{{ bytes(info.databaseCache.workerHeapUsed) }} / {{ bytes(info.databaseCache.workerHeapLimit) }}</b></span>
                </div>
                <p v-if="conversionLimitSource" class="performance-limit-source">Лимит конвертации задан в <code>{{ conversionLimitSource }}</code>.</p>
                <p v-if="info.indexMemory" class="performance-muted">При экономии памяти сервер собирает индекс частями. Потребуется место на диске, индексация может занять больше времени. Чтобы изменить число рабочих потоков, перезапустите сервер.</p>
                <details v-if="standardProfiles.length" class="performance-details performance-guide">
                    <summary>Что изменится при смене режима</summary>
                    <p class="performance-muted">
                        «Производительный» позволяет обрабатывать больше запросов от разных клиентов одновременно.
                        На слабом устройстве это может увеличить расход памяти и замедлить отклик.
                    </p>
                    <table class="performance-comparison" aria-label="Лимиты режимов на этом сервере">
                        <thead><tr><th>Режим</th><th>Всего задач</th><th v-for="field in limitFields" :key="field.key">{{ field.label }}</th><th>Очистка в простое</th></tr></thead>
                        <tbody><tr v-for="profile in info.settings.profiles" :key="profile.id" :class="{'performance-choice': profile.id === info.settings.selected}">
                            <th scope="row">{{ profile.name }}</th>
                            <td data-label="Всего задач">{{ limitLabel(profile.limits.total) }}</td>
                            <td v-for="field in limitFields" :key="field.key" :data-label="field.label">{{ limitLabel(profile.limits[field.key]) }}</td>
                            <td data-label="Очистка в простое">{{ idleLabel(profile.id) }}</td>
                        </tr></tbody>
                    </table>
                    <p class="performance-muted">
                        Лимиты задач применяются сразу. Изменения экономии памяти вступают в силу при следующей индексации или перезапуске.
                        В таблице указано время до начала очистки кэшей.
                    </p>
                </details>
            </details>
            <div v-if="info.databaseCache?.available === false" class="text-negative" role="alert">
                {{ info.databaseCache.error || 'Каталог недоступен. Перезапустите сервер для восстановления.' }}
            </div>
            <details ref="benchmark" class="performance-check">
                <summary><q-icon name="la la-chart-line" />Проверка производительности</summary>
                <div class="performance-check-body">
                    <h4>{{ sharedTest ? 'Проверка под нагрузкой' : 'Подбор режима' }}</h4>
                    <p class="performance-muted performance-intro">
                        <template v-if="sharedTest">
                            Лимиты для теста совпадают. Одного замера хватит для всех трёх режимов.
                            <template v-if="memoryChoice === 'auto'">Для экономии памяти подойдёт «Бережный».</template>
                        </template>
                        <template v-else-if="selected === 'compare' && info.benchmarkScenarioVersion">Сравним режимы на одних и тех же книгах из вашей библиотеки.</template>
                        <template v-else-if="selected === 'compare' && info.settings.native">
                            Сравним обработку нескольких книг при одновременных загрузках. Скорость обычного поиска тест не измеряет.
                        </template>
                        <template v-else-if="selected === 'compare'">Сравним скорость и расход памяти на одинаковых задачах.</template>
                        <template v-else-if="selected === 'unlimited' && info.settings.native">Проверим режим «Без ограничений» отдельно. Нагрузка теста ограничена ресурсами сервера.</template>
                        <template v-else-if="sameTestLimits">У стандартных режимов одинаковые лимиты для этой проверки.</template>
                        <template v-else>Для подбора профиля выберите «Сравнить три режима».</template>
                        <template v-if="info.benchmarkScenarioVersion">
                            Проверим обычный и широкий поиск, пока читатели открывают карточки, обложки и книги.
                            <template v-if="info.benchmarkScenarioVersion >= 2">
                                Скачаем оригинал по ссылке OPDS и сравним память до, во время и после нагрузки.
                            </template>
                            У каждого набора лимитов свой кэш. Для точного сравнения запустите проверку, когда сервер свободен.
                        </template>
                        Проверка не меняет настройки сервера.
                    </p>
                    <div class="performance-form">
                        <div>
                            <label for="performance-check-mode">Режим проверки</label>
                            <select id="performance-check-mode" v-model="selected" :disabled="running || busy">
                                <option value="compare">{{ sameTestLimits ? 'Общая проверка трёх режимов' : 'Сравнить три режима' }}</option>
                                <option v-for="profile in info.settings.profiles" :key="profile.id" :value="profile.id">{{ profile.name }}</option>
                                <option value="custom">Свои значения</option>
                            </select>
                        </div>
                        <div class="performance-source">
                            <label for="performance-check-source">Хранилище</label>
                            <select id="performance-check-source" v-model="sourceId" :disabled="running || busy || !info.sources.length" @change="sourceNotice = ''">
                                <option v-if="!info.sources.length" value="">Нет доступных хранилищ</option>
                                <option v-for="source in info.sources" :key="source.id" :value="source.id">{{ source.name }}</option>
                            </select>
                        </div>
                    </div>
                    <div v-if="selected === 'custom' && customLimits" class="performance-custom">
                        <q-input v-for="field in editableFields" :key="field.key" v-model.number="customLimits[field.key]" type="number" outlined dense :label="field.label" min="1" :max="info.settings.hardMax" step="1" :disable="running || busy" />
                        <div v-if="customError" class="text-negative" role="alert">{{ customError }}</div>
                    </div>
                    <div v-if="preferenceStatus" class="performance-muted" role="status">{{ preferenceStatus }}</div>
                    <div v-if="sourceNotice" class="performance-muted" role="status">{{ sourceNotice }}</div>
                    <div class="performance-actions">
                        <q-btn v-if="!running" color="primary" no-caps :label="sharedTest ? 'Проверить отклик и память' : 'Запустить проверку'" :loading="busy" data-testid="performance-start"
                            :disable="!sourceId || !info.settings.benchmarkEnabled || info.databaseCache?.available === false || !!customError" @click="start" />
                        <q-btn v-else outline no-caps label="Остановить" :loading="busy || info.job.state === 'cancelling'" @click="cancel" />
                        <span v-if="!info.settings.benchmarkEnabled" class="performance-muted">Проверка отключена в настройках сервера.</span>
                        <span v-else-if="!running" class="performance-muted">
                            До {{ Math.round(info.settings.benchmarkTimeoutMs / 1000) }} с
                            <template v-if="info.settings.native"> · {{ testLimit === 1 ? 'по одной задаче' : 'до ' + testLimit + ' задач одновременно' }}</template>
                        </span>
                    </div>
                    <div v-if="info.job && info.job.state !== 'completed'" ref="testStatus" class="performance-job" role="status">
                        <div>{{ running ? info.job.stage : (info.job.message || info.job.stage) }} <span v-if="running">· {{ Math.round(info.job.progress * 100) }}%</span></div>
                        <q-linear-progress v-if="running" rounded size="6px" :value="info.job.progress" color="primary" />
                        <div v-if="running && info.job.sample" class="performance-muted">Память {{ bytes(info.job.sample.memoryUsed) }} · CPU {{ cores(info.job.sample.cpuPercent) }} ядра</div>
                    </div>
                    <template v-if="reportSummary">
                        <h4>{{ info.job && info.job.state !== 'completed' ? 'Предыдущая проверка' : 'Результаты проверки' }}</h4>
                        <div class="performance-result" :data-status="advice?.measured ? 'pass' : reportSummary.status" data-testid="performance-result">
                            <div class="performance-muted">
                                {{ [info.report.source?.name, date(info.report.measuredAt)].filter(Boolean).join(' · ') }}
                                <template v-if="readerTest && info.report.parallelReaders"> · Читателей в тесте — {{ info.report.parallelReaders }}</template>
                            </div>
                            <div class="performance-verdict">
                                <div>
                                    <strong>{{ resultHeadline }}</strong>
                                    <div v-if="showReason && !allProfilesPassed && (!advice || advice.measured)" class="performance-reason">{{ info.recommendation.reason }}</div>
                                </div>
                                <template v-if="advice">
                                    <span v-if="advice.profile === info.settings.selected" class="performance-current">Уже включён</span>
                                    <q-btn v-else-if="advice.measured" outline no-caps color="primary" data-testid="performance-apply"
                                        :label="'Включить «' + profileName(advice.profile) + '»'" :disable="busy"
                                        @click="setServerProfile(advice.profile)" />
                                </template>
                            </div>
                            <div class="performance-muted" v-if="advice && !advice.measured">
                                Запас памяти неизвестен. «Производительный» исключён из рекомендаций.
                            </div>
                            <table v-if="limitRows.length" class="performance-comparison performance-limits" aria-label="Лимиты одновременных задач">
                                <thead><tr>
                                    <th>{{ info.report.mode === 'compare' ? 'Лимиты задач' : 'Лимиты теста' }}</th><th>Всего одновременно</th>
                                    <th v-for="field in limitFields" :key="field.key">{{ field.label }}</th>
                                </tr></thead>
                                <tbody>
                                    <tr v-for="row in limitRows" :key="row.profile" :class="{'performance-choice': row.profile === advice?.profile}">
                                        <th scope="row">
                                            {{ profileName(row.profile) }}
                                            <span v-if="row.profile === 'performance' && showConcurrencyHint" class="performance-clients">Для многих клиентов</span>
                                            <span v-if="row.separate" class="performance-clients">Отдельный тест</span>
                                        </th>
                                        <td data-label="Всего одновременно">{{ compactLimit(row.limits?.total) }}</td>
                                        <td v-for="field in limitFields" :key="field.key" :data-label="field.label">{{ compactLimit(row.limits?.[field.key]) }}</td>
                                    </tr>
                                </tbody>
                            </table>
                            <table v-if="info.report.rows?.length" class="performance-comparison" aria-label="Результаты по режимам">
                                <thead><tr><th>Режим</th>
                                    <th v-if="readerTest">Первый проход</th>
                                    <th>{{ readerTest ? 'После прогрева' : 'Время прохода' }}</th>
                                    <template v-if="readerTest">
                                        <th>Поиск</th><th>Широкий поиск</th>
                                        <th v-if="deliveryTest">Карточка</th>
                                        <th>Книга</th>
                                    </template>
                                    <th v-if="deliveryTest">OPDS</th>
                                    <th v-else>Пик памяти</th>
                                    <template v-if="!readerTest"><th>CPU, ядер</th><th>Отклик каталога</th></template>
                                </tr></thead>
                                <tbody><tr v-for="{row, label, chosen} in measuredRows" :key="row.profile" :class="{'performance-choice': chosen}">
                                    <th scope="row">
                                        {{ label }}
                                        <span v-if="chosen" aria-hidden="true">✓</span>
                                    </th>
                                    <td v-if="readerTest" data-label="Первый проход">{{ duration(row.cold?.elapsedMs) }}</td>
                                    <td :data-label="readerTest ? 'После прогрева' : 'Время прохода'">{{ duration(row.elapsedMs) }}</td>
                                    <template v-if="readerTest">
                                        <td data-label="Поиск">{{ duration(row.searchMs) }}</td>
                                        <td data-label="Широкий поиск">{{ duration(row.wideSearchMs) }}</td>
                                        <td v-if="deliveryTest" data-label="Карточка">{{ duration(row.cardMs) }}</td>
                                        <td data-label="Книга">{{ duration(row.bookMs) }}</td>
                                    </template>
                                    <template v-if="deliveryTest">
                                        <td data-label="OPDS">{{ duration(row.opdsMs) }}</td>
                                        <td class="performance-inline-memory" data-label="Память до нагрузки">{{ bytes(row.memoryBefore) }}</td>
                                        <td class="performance-inline-memory" data-label="Пик памяти">{{ bytes(row.peakMemory) }}</td>
                                        <td class="performance-inline-memory" data-label="После нагрузки">{{ bytes(row.memoryAfter) }}</td>
                                    </template>
                                    <td v-else data-label="Пик памяти">{{ bytes(row.peakMemory) }}</td>
                                    <template v-if="!readerTest">
                                        <td data-label="CPU, ядер">{{ cores(row.cpuPercent) }}</td>
                                        <td data-label="Отклик каталога">{{ duration(row.probeP95Ms) }}</td>
                                    </template>
                                </tr></tbody>
                            </table>
                            <table v-if="deliveryTest && measuredRows.length" class="performance-comparison performance-memory-results" aria-label="Расход памяти">
                                <thead>
                                    <tr><th>Память</th><th>До нагрузки</th><th>Пик памяти</th><th>После нагрузки</th></tr>
                                </thead>
                                <tbody>
                                    <tr v-for="{row, label, chosen} in measuredRows" :key="row.profile" :class="{'performance-choice': chosen}">
                                        <th scope="row">{{ label }}</th>
                                        <td>{{ bytes(row.memoryBefore) }}</td>
                                        <td>{{ bytes(row.peakMemory) }}</td>
                                        <td>{{ bytes(row.memoryAfter) }}</td>
                                    </tr>
                                </tbody>
                            </table>
                        </div>
                        <details class="performance-details">
                            <summary>Подробности проверки</summary>
                            <p v-if="advice && (allProfilesPassed || !advice.measured)">{{ advice.reason }}</p>
                            <p v-if="adviceBenefit">{{ adviceBenefit }}</p>
                            <div v-if="reportWorkload" class="performance-muted">{{ reportWorkload }}</div>
                            <div v-if="readerTest" class="performance-muted">
                                Первый проход включает открытие каталога с пустым кэшем. Лимит кэша базы на один замер — {{ bytes(info.report.privateReadCacheBytes) }}.
                                Кэш операционной системы общий. Время передачи по сети не входит в замеры.
                                <template v-if="deliveryTest">Память после нагрузки измерена сразу после удаления тестовых кэшей.</template>
                            </div>
                            <div v-else-if="info.report.warmupRounds" class="performance-muted">
                                {{ info.report.testedGroups > 1 ? 'Для каждого набора лимитов сделали отдельный прогрев и чередовали режимы.' : 'Сделали один прогрев перед замерами.' }}
                                Время прогрева не учитывается.
                            </div>
                            <div v-if="info.report.engine === 'rust'" class="performance-muted">
                                Пик памяти под нагрузкой ·
                                <template v-if="info.report.machine?.memoryScope === 'cgroup'">
                                    {{ readerTest ? 'контейнер без неактивного файлового кэша' : 'весь контейнер, включая файловый кэш' }}.
                                </template>
                                <template v-else>только процесс сервера (RSS).</template>
                            </div>
                            <p class="performance-muted">
                                <template v-if="readerTest">
                                    Поиск проверяем по слову из названия и по одной букве. Отклик p95 показывает, за какое время завершились 95% поисков под нагрузкой.
                                    <template v-if="deliveryTest">
                                        Время карточки включает поиск обложки. Время книги включает карточку, ожидание в очереди и подготовку полного текста.
                                        Для OPDS сервер проходит по ссылке на оригинал и читает весь ответ без передачи по сети.
                                    </template>
                                    <template v-else>Время открытия книги включает ожидание в очереди и подготовку карточки.</template>
                                    Время обложек учитываем только при успешной загрузке.
                                </template>
                                <template v-else>Отклик каталога (p95) показывает, за какое время завершились 95% проб чтения записи под нагрузкой.</template>
                                В одной миллисекунде 1 000 микросекунд. CPU показывает среднее число занятых ядер.
                            </p>
                            <p v-if="info.report.samples" class="performance-muted">
                                Файлов в выборке — {{ info.report.samples.files }}. Книг FB2 или EPUB с проверенным содержимым — {{ info.report.samples.contents }}.
                            </p>
                            <p v-if="advice" class="performance-muted">
                                <template v-if="info.report.criteria?.requiredWins">
                                    При близких результатах выбираем «Сбалансированный», если он прошёл проверку.
                                    Чтобы предпочесть другой режим, нужно ускорение минимум на {{ Math.round(info.report.criteria.minGainRatio * 100) }}%
                                    и {{ duration(info.report.criteria.minGainMs) }} хотя бы в {{ info.report.criteria.requiredWins }} из 6 проходов.
                                    Для «Производительного» на пике должно оставаться не менее {{ Math.round((1 - info.report.criteria.performanceRatio) * 100) }}% памяти.
                                </template>
                                <template v-else>Среди подходящих режимов выбираем самый экономный в пределах 10% от лучшего времени.</template>
                                <template v-if="advice.bestMs">Лучший результат среди них — {{ duration(advice.bestMs) }}.</template>
                            </p>
                            <div v-for="{row, label, index} in measuredRows" :key="row.profile" class="performance-row">
                                <strong>{{ label }}</strong> · {{ statusLabel(reportSummary.rows[index]?.status) }}
                                <div class="performance-muted">
                                    Архивы {{ limitLabel(row.limits?.reviews) }} ·
                                    {{ info.settings.native ? 'проверка содержимого' : 'конвертация' }} {{ limitLabel(row.limits?.conversions) }}
                                    <template v-if="readerTest || !info.settings.native"> · изображения {{ limitLabel(row.limits?.images) }}</template>
                                </div>
                                <dl class="performance-readings">
                                    <template v-if="readerTest">
                                        <div><dt>Первое открытие «Обзора»</dt><dd>{{ duration(row.cold?.overviewMs) }}</dd></div>
                                        <div><dt>«Обзор» после прогрева</dt><dd>{{ duration(row.overviewMs) }}</dd></div>
                                        <div><dt>Первый поиск</dt><dd>{{ duration(row.cold?.searchMs) }}</dd></div>
                                        <div><dt>Первый широкий поиск</dt><dd>{{ duration(row.cold?.wideSearchMs) }}</dd></div>
                                        <div><dt>Первое открытие книг, максимум</dt><dd>{{ duration(row.cold?.bookMs) }}</dd></div>
                                        <div><dt>Первое открытие обложек, максимум</dt><dd>{{ row.cold?.coverMs == null ? '—' : duration(row.cold.coverMs) }}</dd></div>
                                        <div><dt>Обложка после прогрева</dt><dd>{{ row.coverChecks && row.coversFound === 0 ? 'Нет в выборке' : duration(row.coverMs) }}</dd></div>
                                        <template v-if="deliveryTest">
                                            <div><dt>Первая карточка, максимум</dt><dd>{{ duration(row.cold?.cardMs) }}</dd></div>
                                            <div><dt>Первая загрузка OPDS</dt><dd>{{ duration(row.cold?.opdsMs) }}</dd></div>
                                            <div><dt>Загрузок OPDS после прогрева</dt><dd>{{ row.opdsDownloads || '—' }}</dd></div>
                                            <div><dt>Получено по OPDS</dt><dd>{{ row.opdsDownloads ? bytes(row.opdsBytes) : '—' }}</dd></div>
                                        </template>
                                        <div><dt>Поиск под нагрузкой, p95</dt><dd>{{ duration(row.probeP95Ms) }}</dd></div>
                                        <div><dt>CPU, ядер</dt><dd>{{ cores(row.cpuPercent) }}</dd></div>
                                    </template>
                                    <div><dt>Лимит задач</dt><dd>{{ limitLabel(row.limits?.total) }}</dd></div>
                                    <template v-if="readerTest">
                                        <div><dt>Проход без прогрева</dt><dd>{{ duration(row.cold?.elapsedMs) }}</dd></div>
                                        <div><dt>После прогрева, медиана</dt><dd>{{ duration(row.elapsedMs) }}</dd></div>
                                    </template>
                                    <template v-else>
                                        <div><dt>Первый проход</dt><dd>{{ duration(row.firstPassMs) }}</dd></div>
                                        <div><dt>Второй проход</dt><dd>{{ duration(row.repeatPassMs) }}</dd></div>
                                    </template>
                                    <div><dt>CPU-время</dt><dd>{{ row.cpuTimeMs > 0 ? duration(row.cpuTimeMs) : '—' }}</dd></div>
                                    <div><dt>{{ info.report.warmupRounds && !readerTest ? 'После прогрева' : 'Память до теста' }}</dt><dd>{{ bytes(row.memoryBefore) }}</dd></div>
                                    <div v-if="row.memoryAfter != null"><dt>После нагрузки</dt><dd>{{ bytes(row.memoryAfter) }}</dd></div>
                                    <div><dt>Прирост до пика</dt><dd>{{ bytes(row.memoryDelta) }}</dd></div>
                                    <div><dt>Задержка таймера</dt><dd>{{ duration(row.timerLagP95Ms) }}</dd></div>
                                    <div><dt>Проб отклика</dt><dd>{{ row.probeSamples ?? '—' }}</dd></div>
                                </dl>
                                <ul v-if="reportSummary.rows[index]?.notes.length"><li v-for="note in reportSummary.rows[index].notes" :key="note">{{ note }}</li></ul>
                            </div>
                            <ul><li v-for="note in [...reportSummary.notes, ...(info.report.warnings || [])]" :key="note">{{ note }}</li></ul>
                        </details>
                    </template>
                    <details v-if="selected !== 'compare'" class="performance-details">
                        <summary>Параметры запуска · {{ profileName(selected) }}</summary>
                        <p class="performance-muted">Для применения измените окружение и перезапустите сервер.</p>
                        <pre>{{ compose }}</pre>
                        <div class="performance-copy">
                            <q-btn outline no-caps label="Скопировать Compose" :disable="!!customError" @click="copy(compose)" />
                            <q-btn flat no-caps label="Скопировать docker run" :disable="!!customError" @click="copy(docker)" />
                        </div>
                    </details>
                </div>
            </details>
        </template>
        <div v-else-if="!error" class="performance-muted" role="status">Загрузка показателей…</div>
    </section>
</template>

<script>
import {copyToClipboard} from 'quasar';
import preferencesModel from './performancePreferences';
import {summarizeReport} from '../../../../shared/ResourceBenchmarkSummary';

export default {
    emits: ['runtime-updated'],
    data: () => ({info:null, sourceId:'', selected:'', error:'', busy:false, timer:null, generation:0, disposed:false, inactive:false,
        customLimits:null, profileDraft:null, previousCpu:null, cpuPercent:null,
        limitFields:[{key:'reviews', label:'Архивы'}, {key:'images', label:'Обложки'}, {key:'conversions', label:'Конвертация'}, {key:'background', label:'Фон'}],
        preferences:new preferencesModel.PerformancePreferences(), preferenceContext:'', preferencesReady:false, contextVersion:0,
        preferenceStatus:'',sourceNotice:'',
        customFields:[{key:'total', label:'Всего одновременно'}, {key:'images', label:'Изображения'}, {key:'reviews', label:'Архивы'}, {key:'conversions', label:'Конвертация'}]}),
    computed: {
        profileFields() {return [{key:'total', label:'Всего задач'}, ...this.limitFields];},
        fixedLimits() {
            return this.profileFields.filter(field => this.info?.settings.overrides?.[field.key] != null);
        },
        profileLimits() {
            if (!this.profileDraft) return null;
            const {overrides,hardMax} = this.info.settings;
            const limits = {...this.profileDraft};
            for (const {key} of this.profileFields) {
                if (overrides?.[key] != null)
                    limits[key] = Math.min(overrides[key], key === 'total' ? hardMax : limits.total || hardMax);
            }
            return limits;
        },
        profileError() {
            if (!this.profileDraft) return '';
            return this.limitError(this.profileLimits, this.profileFields);
        },
        memoryChoice() {
            const mode = this.info?.indexMemory;
            const value = mode?.locked ? mode.next : mode?.selected;
            return value == null ? 'auto' : value ? 'on' : 'off';
        },
        conversionLimitSource() {
            const settings = this.info?.settings;
            if (settings?.selected !== 'unlimited' || settings.limits.conversions == null) return '';
            const limit = settings.limits.conversions;
            const env = settings.launchEnv || {};
            for (const key of ['INPX_RESOURCE_CONVERSIONS', 'INPX_CONVERSION_CONCURRENCY', 'INPX_RESOURCE_TOTAL', 'INPX_RESOURCE_MAX_PROCESSES']) {
                if (Number(env[key]) === limit) return key;
            }
            return settings.fileConversionLimit === limit ? 'config.json · conversionConcurrency' : '';
        },
        preferenceIdentity() {return preferencesModel.preferenceScope(this.$store?.state.config,this.$store?.state.settings);},
        testDraft() {return {selected:this.selected,sourceId:this.sourceId,customLimits:this.customLimits};},
        standardProfiles() {
            const settings = this.info?.settings;
            return settings?.native ? settings.profiles.filter(p => p.id !== 'unlimited') : [];
        },
        sameTestLimits() {
            const profiles = this.standardProfiles;
            if (profiles.length !== 3) return false;
            const cap = Math.min(this.info.settings.hardMax, this.info.benchmarkSampleSize || Infinity);
            const kinds = this.info.benchmarkScenarioVersion ? ['total','reviews','images','conversions'] : ['reviews','conversions'];
            return kinds.every(key => {
                const width = p => Math.min(cap, p.limits.total, p.limits[key]);
                return profiles.every(p => width(p) === width(profiles[0]));
            });
        },
        sharedTest() {return this.selected === 'compare' && this.sameTestLimits;},
        testLimit() {
            const {settings,benchmarkSampleSize} = this.info;
            const cap = Math.min(settings.hardMax, benchmarkSampleSize || settings.hardMax);
            if (this.selected === 'custom') return Math.min(Number(this.customLimits?.total) || cap, cap);
            const profiles = settings.profiles.filter(p => this.selected === 'compare' ? p.id !== 'unlimited' : p.id === this.selected);
            return Math.min(cap, Math.max(1,...profiles.map(p => p.limits.total ?? cap)));
        },
        readerTest() {return [1,2].includes(this.info?.report?.scenarioVersion);},
        deliveryTest() {return this.info?.report?.scenarioVersion === 2;},
        allProfilesPassed() {
            return this.readerTest && this.advice?.measured && this.reportSummary.rows.every(row => row.status === 'pass');
        },
        showConcurrencyHint() {
            if (!this.allProfilesPassed || this.advice.profile !== 'balanced') return false;
            const {rows,criteria} = this.info.report;
            const fast = rows.find(row => row.profile === 'performance');
            const balanced = rows.find(row => row.profile === 'balanced');
            return fast?.memoryRatio != null && fast.memoryRatio <= criteria?.performanceRatio
                && ['total','reviews','images','conversions'].some(key => fast.limits?.[key] > balanced?.limits?.[key]);
        },
        adviceBenefit() {
            if (!this.readerTest || !this.advice) return '';
            const {report,settings} = this.info;
            const chosen = report.rows.find(r => r.profile === this.advice.profile);
            const current = report.rows.find(r => r.profile === settings.selected);
            if (!chosen?.limits) return '';
            const benefit = {
                economy:'Меньше одновременных загрузок и ниже нагрузка при чтении с нескольких устройств.',
                balanced:'Можно читать одновременно с нескольких устройств. Через 20 минут простоя сервер освобождает кэши.',
                performance:'Больше одновременных загрузок. Кэши остаются в памяти для быстрого повторного доступа.',
            };
            const delta = current?.elapsedMs - chosen?.elapsedMs;
            if (chosen && current && delta > 0 && current.measuredAs !== chosen.measuredAs) {
                return 'По сравнению с текущим режимом проход быстрее на ' + this.duration(delta) + '.';
            }
            if (this.allProfilesPassed && (this.advice.profile === 'balanced' || this.info.indexMemory?.locked)) return '';
            if (this.info.indexMemory?.selected === true || this.info.indexMemory?.locked) {
                return 'Лимит задач в проверке — ' + chosen.limits.total + '. Настройка Low Memory сохранится.';
            }
            return benefit[this.advice.profile] || '';
        },
        reportSummary() {return this.info?.report ? summarizeReport(this.info.report):null;},
        limitRows() {
            const {report,settings} = this.info;
            if (!report.rows?.some(row => row.limits) || (!this.readerTest && report.mode !== 'compare')) return [];
            const unlimited = settings.profiles.find(p => p.id === 'unlimited');
            if (report.mode !== 'compare' || report.stale || report.legacy || !unlimited
                || report.rows.some(row => row.profile === 'unlimited')) return report.rows;
            return [...report.rows, {profile:unlimited.id, limits:unlimited.limits, separate:true}];
        },
        measuredRows() {
            const groups = new Map();
            for (const [index,row] of (this.info?.report?.rows || []).entries()) {
                const key = row.measuredAs || row.profile;
                if (!groups.has(key)) groups.set(key,{row,index,names:[],chosen:false});
                const group = groups.get(key);
                group.names.push(this.profileName(row.profile));
                if (this.advice?.profile === row.profile) group.chosen = true;
            }
            return [...groups.values()].map(group => ({...group,
                label:group.names.length === 3 ? 'Все три режима' : group.names.join(' и ')}));
        },
        reportWorkload() {
            const rows = this.info.report.rows;
            const first = rows?.[0];
            if (!first?.tasksPerPass || !first.rounds || !rows.every(r => r.tasksPerPass === first.tasksPerPass && r.rounds === first.rounds)) return '';
            if (this.readerTest) {
                return 'После прогрева показаны медианы за ' + first.rounds + ' проходов. Чем меньше время, тем быстрее сервер. Пик памяти включает первый запуск.';
            }
            if (this.info.report.engine === 'rust' && first.tasksPerStage) {
                const deep = first.tasksPerPass > first.tasksPerStage;
                return 'В каждом из ' + first.rounds + ' проходов — ' + first.tasksPerStage + ' проверок файлов'
                    + (deep ? ' и ' + first.tasksPerStage + ' проверок содержимого' : '') + '. Чем меньше время, тем лучше.';
            }
            return 'Операций за проход — ' + first.tasksPerPass + ' · проходов на режим — ' + first.rounds + '.';
        },
        showReason() {
            const {report, recommendation, job} = this.info;
            return report.schema === 2 && !report.legacy && !report.stale && !!recommendation?.reason
                && (!job || job.state === 'completed') && (!this.sourceId || report.source?.id === this.sourceId);
        },
        advice() {
            const {report, recommendation} = this.info;
            if (!this.showReason || report.mode !== 'compare' || report.rows?.length !== 3
                || !['economy','balanced','performance'].includes(recommendation.profile)) return null;
            const i = report.rows.findIndex(row => row.profile === recommendation.profile);
            const row = this.reportSummary.rows[i];
            if (!row || report.rows.some(r => r.otherWork) || report.rows[i].completed !== true) return null;
            if (recommendation.measured) return report.confidence === 'measured' && row.status === 'pass' ? recommendation : null;
            if (recommendation.suggested && recommendation.profile !== 'performance' && report.engine === 'rust'
                && report.rows[i].memoryScope === 'process' && row.status === 'insufficient'
                && row.checks.probe?.status === 'pass' && row.checks.eventLoop?.status === 'pass') return recommendation;
            return null;
        },
        resultHeadline() {
            const {report} = this.info, summary = this.reportSummary;
            if (report.legacy || report.schema !== 2) return 'Старый формат отчёта. Повторите проверку.';
            if (report.stale) return 'Параметры сервера изменились. Повторите проверку.';
            if (this.advice) return (this.advice.measured ? 'Рекомендуем' : 'Предварительно рекомендуем') + ' «' + this.profileName(this.advice.profile) + '»';
            if (this.sourceId && report.source?.id && report.source.id !== this.sourceId) return 'Результаты другого хранилища';
            if (report.mode === 'compare' && this.showReason) {
                if (this.info.recommendation.sameLimits && summary.status === 'pass'
                    && report.rows.some(row => row.profile === this.info.settings.selected))
                    return 'Можно оставить «' + this.profileName(this.info.settings.selected) + '»';
                return 'Сравнение без рекомендации';
            }
            if (summary.status === 'attention') {
                const slow = summary.rows.find(row => row.checks.probe?.status === 'fail');
                if (slow) return this.profileName(slow.profile) + ' — отклик ' + this.duration(slow.checks.probe.value) + ' при пороге ' + this.duration(slow.checks.probe.maximum);
            }
            return {pass:'Показатели в норме', insufficient:'Предварительный результат', attention:'Есть отклонения', failed:'Проверка завершилась с ошибкой'}[summary.status];
        },
        running() {return ['running','cancelling'].includes(this.info?.job?.state);},
        editableFields() {
            if (!this.info?.settings.native) return this.customFields;
            return this.customFields.filter(field=>this.info.benchmarkScenarioVersion || field.key !== 'images').map(field =>
                field.key === 'conversions' ? {...field,label:'Проверка содержимого'} : field);
        },
        customError() {
            if (this.selected !== 'custom') return '';
            return this.limitError(this.customLimits, this.editableFields);
        },
        environment() {
            if(this.selected==='compare')return {};
            const env = {...this.info?.settings?.launchEnv, INPX_RESOURCE_PROFILE:this.selected === 'custom' ? 'performance' : this.selected};
            if (this.selected === 'custom' && this.customLimits && !this.customError) Object.assign(env, {
                INPX_RESOURCE_MAX_PROCESSES:String(this.customLimits.total), INPX_RESOURCE_IMAGES:String(this.customLimits.images),
                INPX_RESOURCE_TOTAL:String(this.customLimits.total),
                INPX_RESOURCE_BACKGROUND:String(Math.min(this.info.settings.limits.background ?? this.customLimits.total, this.customLimits.total)),
                INPX_RESOURCE_REVIEWS:String(this.customLimits.reviews), INPX_RESOURCE_CONVERSIONS:String(this.customLimits.conversions)});
            return env;
        },
        compose() {return 'environment:\n' + Object.entries(this.environment).map(([name, value]) => `  ${name}: "${value}"`).join('\n');},
        docker() {return Object.entries(this.environment).map(([name, value]) => `-e ${name}=${value}`).join(' ');},
    },
    watch: {
        preferenceIdentity() {this.restorePreferences();this.refresh();},
        testDraft: {deep:true,handler() {this.savePreferences();}},
    },
    mounted() {this.restorePreferences();this.refresh();},
    activated() {
        if (!this.inactive) return;
        this.inactive = false;
        this.refresh();
    },
    deactivated() {
        this.inactive = true;
        clearTimeout(this.timer);
        this.timer = null;
    },
    beforeUnmount() {this.savePreferences();this.disposed = true;this.generation++;clearTimeout(this.timer);},
    methods: {
        restorePreferences() {
            if(this.preferencesReady)this.savePreferences(this.preferenceContext);
            this.preferencesReady=false;this.contextVersion++;this.generation++;clearTimeout(this.timer);this.timer=null;
            this.info=null;this.profileDraft=null;this.previousCpu=null;this.cpuPercent=null;this.error='';this.busy=false;this.sourceNotice='';
            this.preferenceContext=this.preferenceIdentity;
            const saved=this.preferences.read(this.preferenceContext);
            this.selected=saved?.selected || '';this.sourceId=saved?.sourceId || '';this.customLimits=saved?.customLimits || null;
            this.preferencesReady=true;
            this.preferenceStatus = this.preferences.available ? '' : 'Выбор сохранится только на время сеанса.';
        },
        savePreferences(scope=this.preferenceContext) {
            if(!this.preferencesReady || !scope || !this.selected || !this.customLimits)return;
            const saved=this.preferences.write(scope,this.testDraft);
            if(scope===this.preferenceContext)this.preferenceStatus=saved ? ''
                : 'Не удалось сохранить выбор в браузере. Настройки доступны до закрытия панели.';
        },
        scheduleRefresh() {
            clearTimeout(this.timer);
            if(!this.disposed && !this.inactive)this.timer=setTimeout(()=>this.refresh(),this.running ? 1000:5000);
        },
        async refresh() {
            clearTimeout(this.timer);this.timer=null;
            const generation = ++this.generation;
            try {
                const info = await this.$root.api.getAdminPerformance();
                if (this.disposed || generation !== this.generation) return;
                const at = performance.now();
                const scope = info.machine.memoryScope === 'cgroup' && Number.isFinite(info.machine.cpuUsageUs) ? 'cgroup' : 'process';
                const usage = scope === 'cgroup' ? info.machine.cpuUsageUs
                    : info.processCpu ? info.processCpu.user + info.processCpu.system : null;
                this.cpuPercent = null;
                if (Number.isFinite(usage) && this.previousCpu?.scope === scope && usage >= this.previousCpu.usage && at > this.previousCpu.at)
                    this.cpuPercent = 100 * (usage - this.previousCpu.usage) / ((at - this.previousCpu.at) * 1000);
                this.previousCpu = Number.isFinite(usage) ? {at, usage, scope} : null;
                const wasRunning = this.running;
                this.info = info; this.error = '';
                if (this.running && !wasRunning) this.$nextTick?.(() => {
                    if (this.$refs.benchmark) this.$refs.benchmark.open = true;
                });
                if (!info.sources.some(item => item.id === this.sourceId)) {
                    if(this.sourceId)this.sourceNotice=info.sources[0] ? 'Хранилище недоступно. Выбрано «'+info.sources[0].name+'».' : '';
                    this.sourceId = info.sources[0]?.id || '';
                }
                if (!this.selected || !['custom','compare',...info.settings.profiles.map(profile=>profile.id)].includes(this.selected))
                    this.selected = info.settings.native ? 'compare' : info.settings.selected;
                if (!this.customLimits) {
                    const defaults = info.settings.selected === 'unlimited'
                        ? info.settings.profiles.find(p => p.id === 'balanced').limits : info.settings.limits;
                    const {total, images, reviews, conversions} = defaults;
                    this.customLimits = {total, images, reviews, conversions};
                }
            } catch (error) {
                if (!this.disposed && generation === this.generation) this.error = error.message || String(error);
            } finally {
                if (!this.disposed && generation === this.generation)this.scheduleRefresh();
            }
        },
        limitError(limits, fields) {
            const max = this.info?.settings.hardMax || 1;
            if (!limits || fields.some(({key}) => !Number.isInteger(limits[key]) || limits[key] < 1 || limits[key] > max))
                return `Укажите целые значения от 1 до ${max}.`;
            return fields.some(({key}) => limits[key] > limits.total) ? 'Лимит отдельного вида задач превышает общий.' : '';
        },
        environmentLimit(key) {
            const env = this.info.settings.launchEnv || {};
            const name = 'INPX_RESOURCE_' + key.toUpperCase();
            if (env[name]) return name;
            return key === 'conversions' && env.INPX_CONVERSION_CONCURRENCY ? 'INPX_CONVERSION_CONCURRENCY' : '';
        },
        limitSource({key}) {
            if (this.info.settings.overrides?.[key] == null) return '';
            return this.environmentLimit(key) || 'Лимит для всех режимов';
        },
        canClearLimit({key}) {
            return this.info.settings.native && !this.environmentLimit(key);
        },
        async clearLimit(field) {
            if (this.busy || this.running || !this.canClearLimit(field) || !this.limitSource(field)) return;
            const context = this.contextVersion;
            const message = 'У каждого режима снова будет свой лимит «' + field.label + '». Изменение действует для всех пользователей.';
            if (!await this.$root.stdDialog.confirm(message, 'Снять общий лимит?') || this.disposed || context !== this.contextVersion) return;
            const key = 'resource' + field.key[0].toUpperCase() + field.key.slice(1);
            await this.updateRuntime({[key]:null});
        },
        updateRuntime(settings) {
            const context = this.contextVersion;
            return this.performAction(async() => {
                const result = await this.$root.api.saveAdminRuntime(settings);
                if (result?.runtime && !this.disposed && context === this.contextVersion) this.$emit('runtime-updated', result.runtime);
            });
        },
        editProfile() {
            const {customLimits, selected, limits, profiles, hardMax} = this.info.settings;
            const defaults = customLimits || (selected === 'unlimited' ? profiles.find(p => p.id === 'balanced').limits : limits);
            const total = Math.min(this.info.settings.overrides?.total ?? defaults.total, hardMax);
            this.profileDraft = Object.fromEntries(this.profileFields.map(({key}) => [key, Math.min(defaults[key], total)]));
        },
        limitsForSave() {
            const limits = {...this.profileLimits};
            const {customLimits, overrides, hardMax} = this.info.settings;
            if (!customLimits || !overrides) return limits;

            // Keep saved values for locked fields, including those capped by a temporary total.
            if (overrides.total != null) {
                const editable = this.limitFields.filter(({key}) => overrides[key] == null);
                limits.total = Math.min(hardMax, Math.max(customLimits.total, ...editable.map(({key}) => limits[key])));
            }
            for (const {key} of this.limitFields) {
                const capped = overrides.total != null && customLimits[key] > overrides.total && limits[key] === overrides.total;
                if (overrides[key] != null || capped) limits[key] = Math.min(customLimits[key], limits.total);
            }
            return limits;
        },
        async saveProfile() {
            if (!this.profileDraft || this.profileError || this.busy || this.running) return;
            const draft = this.profileDraft;
            const limits = this.limitsForSave();
            await this.performAction(() => this.$root.api.setAdminResourceProfile('custom', limits));
            if (draft === this.profileDraft && !this.error) this.profileDraft = null;
        },
        async testProfile() {
            if (!this.profileDraft || this.profileError || this.busy || this.running || !this.sourceId) return;
            const options = {sourceId:this.sourceId, mode:'custom', limits:this.profileLimits};
            await this.performAction(() => this.$root.api.startAdminBenchmark(options));
            if (this.$refs.benchmark && !this.error) {
                this.$refs.benchmark.open = true;
                this.$refs.testStatus?.scrollIntoView({block:'center'});
            }
        },
        async setServerProfile(profile, select) {
            if (profile === 'custom') return this.editProfile();
            this.profileDraft = null;
            await this.performAction(() => this.$root.api.setAdminResourceProfile(profile));
            if (select && this.info) select.value = this.info.settings.requested || this.info.settings.selected;
        },
        async setIndexMemory(choice, select) {
            const lowMemoryMode = choice === 'auto' ? null : choice === 'on';
            await this.updateRuntime({lowMemoryMode});
            select.value = this.memoryChoice;
        },
        start() {
            if(this.busy || this.running || !this.sourceId || this.customError)return;
            this.sourceNotice = '';
            const options=preferencesModel.testOptions(this.testDraft);
            if (this.info.settings.native && !this.info.benchmarkScenarioVersion && options.mode === 'custom') options.limits.images = 1;
            return this.performAction(()=>this.$root.api.startAdminBenchmark(options));
        },
        cancel() {return this.performAction(()=>this.$root.api.cancelAdminBenchmark());},
        async performAction(operation) {
            if(this.disposed || this.busy)return;
            const context=this.contextVersion;
            this.busy=true;this.generation++;clearTimeout(this.timer);this.timer=null;
            try {await operation();if(!this.disposed && context===this.contextVersion)await this.refresh();}
            catch(error) {if(!this.disposed && context===this.contextVersion)this.error=error.message || String(error);}
            finally {if(!this.disposed && context===this.contextVersion){this.busy=false;if(!this.timer)this.scheduleRefresh();}}
        },
        async copy(value) {
            try {await copyToClipboard(value); this.$q.notify({type:'positive', message:'Настройки запуска скопированы'});}
            catch (_) {this.error = 'Не удалось скопировать. Выделите настройки в блоке выше.';}
        },
        compactLimit(value) {return value === null ? '∞' : value ?? '—';},
        limitLabel(value) {return value === null ? 'без лимита' : value ?? '—';},
        idleLabel(profile) {
            const low = this.memoryChoice === 'auto' ? profile === 'economy' : this.memoryChoice === 'on';
            return low ? '1–2 мин' : profile === 'balanced' ? '20–21 мин' : 'Кэш сохраняется';
        },
        profileName(id) {return id === 'custom' ? 'Свои значения' : id==='compare' ? 'Сравнение трёх режимов' : this.info?.settings.profiles.find(item => item.id === id)?.name || id;},
        statusLabel(value) {return {pass:'В пределах критериев',attention:'Требует внимания',failed:'Ошибка проверки',insufficient:'Предварительно'}[value] || 'Предварительно';},
        number(value) {return Number.isFinite(value) ? value.toLocaleString('ru-RU', {maximumFractionDigits:1}) : '—';},
        cores(percent) {
            if (!Number.isFinite(percent)) return '—';
            return percent > 0 && percent < 1 ? '< 0,01' : (percent / 100).toLocaleString('ru-RU', {maximumFractionDigits:2});
        },
        bytes(value) {
            if (!Number.isFinite(value)) return '—';
            const mib = value / (1024 * 1024);
            return mib > 0 && mib < 0.1 ? '< 0,1 МиБ' : this.number(mib) + ' МиБ';
        },
        duration(value) {
            if (!Number.isFinite(value)) return '—';
            if (value < 0) return '—';
            if (value < 0.001) return '< 1 мкс';
            if (value < 1) return Math.round(value * 1000) + ' мкс';
            if (value >= 1000) return (value / 1000).toLocaleString('ru-RU', {maximumFractionDigits:2}) + ' с';
            return this.number(value) + ' мс';
        },
        date(value) {return value ? new Date(value).toLocaleString('ru-RU', {dateStyle:'short',timeStyle:'short'}) : '';},
    },
};
</script>

<style scoped>
.performance-panel {container-type:inline-size; min-width:0; color:var(--app-text);}
.performance-check {margin-top:10px; border:1px solid var(--app-border); border-radius:12px; min-width:0;}
.performance-check > summary {box-sizing:border-box; cursor:pointer; display:flex; gap:12px; padding:10px 14px; align-items:center; min-height:48px; list-style:none; font-weight:600;}
.performance-check > summary::-webkit-details-marker {display:none;}
.performance-check > summary .q-icon {color:var(--app-primary); font-size:20px;}
.performance-check > summary::after {
    content: ''; width: 8px; height: 8px; margin: 0 5px 3px auto; flex-shrink: 0;
    border: solid var(--app-muted); border-width: 0 1.5px 1.5px 0; transform: rotate(45deg);
}
.performance-check[open] > summary::after {transform: rotate(225deg); margin-bottom: -4px;}
.performance-check-body {padding:0 12px 12px; min-width:0;}
.performance-check-body h4:first-child {margin-top:4px;}
.performance-check > summary:focus-visible {outline:2px solid var(--app-link); outline-offset:1px; border-radius:inherit;}
.performance-active,.performance-actions,.performance-copy {display:flex; align-items:center; justify-content:space-between; gap:10px 16px; flex-wrap:wrap;}
.performance-panel h3,.performance-panel h4 {margin:0; font-weight:700; line-height:1.3; letter-spacing:normal;}
.performance-panel h3 {font-size:18px;} .performance-panel h4 {font-size:15px; margin:20px 0 10px;}
.performance-muted {color:var(--app-muted); font-size:13px; line-height:1.45;}
.performance-memory {margin:8px 0; overflow-wrap:anywhere;}
.performance-memory b {color:var(--app-text);}
.performance-active,.performance-result {padding:12px 14px; margin-top:8px; background:var(--app-surface-2); border-radius:8px;}
.performance-active div,.performance-result {display:grid; gap:3px;}
.performance-active > span {font-size:13px; color:var(--app-muted);}
.performance-active b {color:var(--app-text);}
.performance-details {border-bottom:1px solid var(--app-border); min-width:0; padding:9px 0;}
.performance-limit-source {color:var(--app-muted); font-size:12px; overflow-wrap:anywhere;}
.performance-details:last-child {border-bottom:0; padding-bottom:0;}
.performance-details summary {cursor:pointer; width:fit-content; max-width:100%; padding:4px 0; font-size:13px; color:var(--app-link); font-weight:600;}
.performance-guide p {margin:8px 0;}
.performance-details :is(summary,pre):focus-visible {outline:2px solid var(--app-link); outline-offset:2px;}
.performance-stats,.performance-actions,.performance-copy {display:flex; gap:8px 16px; flex-wrap:wrap; margin:10px 0; justify-content:flex-start;}
.performance-form,.performance-custom {display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,180px),1fr)); gap:10px;}
.performance-form > div {display:grid; min-width:0; gap:4px;}
.performance-server-profile {min-width:0; max-width:100%;}
@container (max-width: 580px) {.performance-server-profile {width:100%;}}
.performance-editor {padding:14px; margin:10px 0; border:1px solid var(--app-border); border-radius:8px;}
.performance-editor-title {display:flex; align-items:baseline; gap:4px 12px; flex-wrap:wrap; justify-content:space-between;}
.performance-editor-fields {display:grid; grid-template-columns:repeat(5,minmax(0,1fr)); gap:10px; margin-top:10px;}
.performance-limit {display:grid; min-width:0; gap:4px; align-content:start;}
.performance-limit-label {display:flex; align-items:center; gap:4px; overflow-wrap:anywhere; color:var(--app-muted); font-size:13px;}
.performance-limit b {font-weight:650; font-size:21px; line-height:1.25; font-variant-numeric:tabular-nums;}
.performance-fixed {display:flex; align-items:center; flex-wrap:wrap; gap:2px 8px; margin-top:8px; font-size:13px; overflow-wrap:anywhere; color:var(--app-muted);}
.performance-fixed span {min-width:0;}
.performance-fixed .q-btn {font-size:13px;}
.performance-editor input:disabled {opacity:.65; cursor:not-allowed;}
.performance-editor p {margin:8px 0 0; font-size:13px;}
.performance-editor .performance-actions {margin:14px 0 0; gap:8px;}
.performance-server-profile label,.performance-form label {font-size:13px; color:var(--app-muted);}
.performance-server-profile select,.performance-form select,.performance-editor input {width:100%; min-width:0; min-height:40px; font:inherit; font-size:14px; color:var(--app-text); background:var(--app-surface-2); border:1px solid var(--app-border); border-radius:7px; padding:6px 9px;}
.performance-server-profile select:focus-visible,.performance-form select:focus-visible,.performance-editor input:focus-visible {outline:2px solid var(--app-link); outline-offset:1px;}
.performance-custom,.performance-job {margin-top:12px;}
.performance-custom > .text-negative {grid-column:1/-1;}
.performance-job {display:grid; gap:6px;}
.performance-intro {margin:0 0 12px;}
.performance-result {gap:8px; overflow-wrap:anywhere; font-variant-numeric:tabular-nums;}
.performance-verdict {display:flex; gap:8px 18px; align-items:center; flex-wrap:wrap;}
.performance-verdict > div {flex:1 1 270px; min-width:0;}
.performance-verdict strong {font-size:17px; line-height:1.35;}
.performance-reason {margin-top:4px; font-size:14px;}
.performance-current {color:var(--app-link); font-size:13px; font-weight:600;}
.performance-result[data-status="pass"] {border-inline-start:3px solid var(--app-link);}
.performance-result[data-status="attention"],.performance-result[data-status="failed"] {border-inline-start:3px solid var(--q-negative);}
.performance-result[data-status="insufficient"] {border-inline-start:3px solid var(--q-warning);}
.performance-details pre {max-width:100%; overflow-x:auto; margin:10px 0;}
.performance-details pre {padding:10px; background:var(--app-surface-2); border-radius:6px; font-size:12px;}
.performance-details p,.performance-details ul {margin:8px 0;}
.performance-details ul {padding-inline-start:20px; font-size:13px;}
.performance-row {margin:14px 0; border-top:1px solid var(--app-border); padding-top:12px;}
.performance-readings {display:grid; grid-template-columns:repeat(auto-fit,minmax(min(126px,100%),1fr)); gap:8px 14px; margin:10px 0;}
.performance-readings dt {font-size:12px; color:var(--app-muted);}
.performance-readings dd {font-size:14px; font-weight:600; margin:0;}
table {border-collapse:collapse; font-size:13px;}
th,td {text-align:start; padding:6px 10px; border-bottom:1px solid var(--app-border); white-space:nowrap;}
.performance-clients {display:inline-block; margin-inline-start:6px; font-size:12px; font-weight:400; color:var(--app-muted);}
.performance-comparison {width:100%; margin:0 0 4px; font-size:14px;}
.performance-comparison th,.performance-comparison td {padding:9px 7px; white-space:normal; overflow-wrap:anywhere;}
.performance-comparison thead th {font-size:12px; font-weight:500; color:var(--app-muted);}
.performance-comparison :is(td,th):not(:first-child) {text-align:end;}
.performance-comparison th[scope="row"] {font-weight:500;}
.performance-comparison .performance-choice {background:color-mix(in srgb,var(--app-link) 10%,transparent);}
.performance-comparison .performance-choice th,.performance-comparison .performance-choice td:first-of-type,.performance-comparison .performance-choice td[data-label="После прогрева"] {color:var(--app-link); font-weight:700;}
.performance-comparison tr:last-child td,.performance-comparison tr:last-child th[scope="row"] {border:0;}
@media (max-width:600px) {.performance-check-body {padding:0 8px 10px;} .performance-form {grid-template-columns:1fr;}}
@container (max-width:300px) {
    .performance-check > summary {padding-inline:8px; gap:6px; overflow-wrap:anywhere; font-size:13px;}
}
.performance-inline-memory {display:none;}
@container (max-width:680px) {
    .performance-editor-fields {grid-template-columns:repeat(2,minmax(0,1fr));}
    .performance-limit:first-child {grid-column:1/-1;}
    .performance-editor {padding:10px;}
    .performance-limit-label {font-size:12px;}
    .performance-limit b {font-size:18px;}
    .performance-editor .performance-actions > * {width:100%;}
    .performance-comparison.performance-memory-results {display:none;}
    .performance-inline-memory {display:block;}
    .performance-comparison thead {position:absolute; width:1px; height:1px; overflow:hidden; clip-path:inset(50%);}
    .performance-comparison tbody,.performance-comparison {display:block;}
    .performance-comparison tr {display:grid; grid-template-columns:1fr 1fr; gap:5px 7px; padding:8px; border-top:1px solid var(--app-border);}
    .performance-comparison tr > * {padding:0; border:0;}
    .performance-comparison :is(td,th):not(:first-child) {text-align:start;}
    .performance-comparison th[scope="row"] {grid-column:1/-1; font-weight:600;}
    .performance-comparison td::before {content:attr(data-label); display:block; font-size:11px; color:var(--app-muted);}
    .performance-limits tr {grid-template-columns:repeat(2,minmax(0,1fr)); gap:4px 12px;}
    .performance-limits td {display:flex; align-items:baseline; justify-content:space-between; gap:4px;}
    .performance-limits td:first-of-type {grid-column:1/-1;}
    .performance-limits td::before {font-weight:400;}
    .performance-clients {display:block; margin-inline-start:0;}
}
</style>
