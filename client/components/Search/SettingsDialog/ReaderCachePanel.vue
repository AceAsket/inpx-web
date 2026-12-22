<template>
    <section class="reader-cache" aria-label="Кэш читалки">
        <div class="cache-line">
            <strong>Кэш читалки</strong>
            <q-btn flat dense no-caps color="primary" label="Обновить" :disable="busy" @click="run('refresh')" />
        </div>
        <div class="cache-note">
            Ускоряет повторное открытие тяжёлых FB2. Книги, которые давно не открывали, удаляются из кэша первыми.
        </div>
        <div v-if="stats.readable" class="cache-stats">
            <div><small>На диске</small><b>{{ size }} МиБ</b></div>
            <div><small>Книг</small><b>{{ stats.books }}</b></div>
            <div><small>Попаданий с запуска</small><b>{{ stats.hits }}</b></div>
        </div>
        <q-linear-progress
            v-if="stats.limitMiB && stats.readable" rounded size="5px" color="primary"
            :value="Math.min(1, stats.bytes / 1048576 / stats.limitMiB)" aria-label="Заполнение кэша читалки"
        />
        <div v-if="!stats.available" class="cache-note" role="status">
            Кэш недоступен. Проверьте права на каталог данных и свободное место на диске. На tmpfs и ramfs постоянный кэш отключён.
        </div>
        <div v-if="stats.locked" class="cache-note">
            Размер задан через INPX_READER_CACHE_MIB. {{ stats.limitMiB ? stats.limitMiB + ' МиБ' : 'Кэш выключен' }}.
        </div>
        <div v-else class="cache-controls">
            <q-toggle v-model="enabled" :disable="busy" dense label="Сохранять на диске" />
            <q-input
                v-model.number="limit" outlined dense type="number" label="Лимит, МиБ" min="1" max="65536" step="1"
                :disable="busy || !enabled" :error="invalid" hide-bottom-space
            />
            <q-btn unelevated dense no-caps color="primary" label="Сохранить" :disable="busy || invalid || !changed" @click="run('save')" />
        </div>
        <div v-if="invalid" class="text-negative" role="alert">
            Укажите целое число от 1 до 65 536 МиБ.
        </div>
        <div v-else-if="!enabled && stats.books" class="cache-note">
            При отключении старые файлы останутся на диске. Их можно удалить отдельно.
        </div>
        <div v-else-if="changed && enabled && limit * 1048576 < stats.bytes" class="cache-note">
            При уменьшении лимита сервер удалит старые копии из кэша.
        </div>
        <div v-if="confirming" class="cache-line">
            <span>Удалить кэш читалки? Оригиналы книг и прогресс чтения сохранятся.</span>
            <q-btn flat dense no-caps :disable="busy" label="Отмена" @click="confirming = false" />
            <q-btn outline dense no-caps color="negative" :disable="busy" label="Удалить копии" @click="run('clear')" />
        </div>
        <q-btn
            v-else outline dense no-caps color="primary" label="Очистить кэш читалки"
            :disable="busy || !stats.books" @click="confirming = true"
        />
        <div v-if="message" role="status" :class="{'text-negative':failed}">
            {{ message }}
        </div>
    </section>
</template>

<script>
export default {
    props: {
        stats: {type:Object, required:true},
        refresh: {type:Function, required:true},
    },
    data() {
        return {
            enabled:this.stats.limitMiB > 0, limit:this.stats.limitMiB || 512,
            busy:false, confirming:false, failed:false, message:'',
        };
    },
    computed: {
        size() {
            const mib = this.stats.bytes / 1048576;
            return mib > 0 && mib < 0.1 ? '< 0,1' : mib.toLocaleString('ru-RU', {maximumFractionDigits:1});
        },
        invalid() {return this.enabled && (!Number.isInteger(this.limit) || this.limit < 1 || this.limit > 65536);},
        changed() {return (this.enabled ? this.limit : 0) !== this.stats.limitMiB;},
    },
    watch: {
        'stats.limitMiB'(current, previous) {
            if ((this.enabled ? this.limit : 0) !== previous) return;
            this.enabled = current > 0;
            if (current) this.limit = current;
        },
    },
    methods: {
        async run(action) {
            if (this.busy) return;
            this.busy = true;
            this.message = '';
            this.failed = false;
            try {
                if (action === 'save') {
                    await this.$root.api.updateAdminCache({readerCacheMiB:this.enabled ? this.limit : 0});
                    this.message = 'Настройки читалки сохранены.';
                } else if (action === 'clear') {
                    const {remaining} = await this.$root.api.adminCleanCache('reader');
                    this.message = remaining ? 'Часть файлов занята или недоступна. Повторите очистку позже.' : 'Кэш читалки очищен.';
                }
                await this.refresh();
            } catch (error) {
                this.failed = true;
                this.message = error.message || String(error);
            } finally {
                this.busy = false;
                this.confirming = false;
            }
        },
    },
};
</script>

<style scoped>
.reader-cache {display:grid; gap:12px; min-width:0; padding-bottom:16px; border-bottom:1px solid var(--app-border); overflow-wrap:anywhere;}
.cache-line,.cache-controls,.cache-stats {display:flex; align-items:center; flex-wrap:wrap; gap:10px 16px;}
.cache-line > :first-child {flex:1 1 140px;}
.cache-controls > :nth-child(2) {flex:1 1 135px; max-width:205px;}
.cache-controls > :last-child {padding-inline:14px;}
.reader-cache > .q-btn {justify-self:start; max-width:100%;}
.cache-stats > div {flex:1 1 80px;}
.cache-stats > div:last-child {flex-basis:135px;}
.cache-note,.cache-stats small {display:block; color:var(--app-muted); font-size:13px;}
.cache-stats b {font-size:16px;}
@media (max-width:480px) {.cache-controls > :first-child {width:100%;}}
</style>
