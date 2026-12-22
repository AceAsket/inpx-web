<template>
    <q-linear-progress v-if="busy" indeterminate />
    <p v-else-if="error" class="text-negative" role="alert">{{ error }}</p>
    <template v-else>
        <div class="row items-center q-gutter-md">
            <q-select v-model="year" outlined dense label="Год" :options="years" style="min-width:120px" />
            <span>За {{ year - 1 }} год — {{ previous.count }}. Разница за год {{ delta > 0 ? '+' : '' }}{{ delta }}.</span>
        </div>
        <div class="year-stats">
            <div><strong>{{ report.count }}</strong>дочитано</div>
            <div><strong>{{ report.distinct }}</strong>разных книг</div>
            <div><strong>{{ report.again }}</strong>перечитано</div>
        </div>
        <p v-if="!report.count">Нет завершённых книг за этот год.</p>
        <template v-else>
            <div class="months" aria-label="Дочитано по месяцам">
                <div v-for="(n,i) in report.months" :key="i">
                    {{ n }}<span :style="{height:(n / Math.max(...report.months) * 84) + 'px'}" />{{ labels[i] }}
                </div>
            </div>
            <div class="year-lists">
                <section v-for="(list, heading) in {'Авторы':report.authors, 'Жанры':report.genres}" :key="heading">
                    <h3 class="text-subtitle1 text-weight-bold">{{ heading }}</h3>
                    <div v-for="[title,count] in list" :key="title" class="rank"><span>{{ title }}</span><b>{{ count }}</b></div>
                </section>
            </div>
            <div v-for="(book, label) in {'Первая книга':report.first, 'Последняя книга':report.last}" :key="label" class="q-mt-sm">
                {{ label }} · {{ new Date(book.at * 1000).toLocaleDateString('ru') }}
                <q-btn flat dense no-caps color="primary" :label="book.title" @click="$emit('open',book)" />
            </div>
        </template>
        <p class="q-mt-md">По датам завершения доступных книг в профиле. Учитывается первое прочтение и сохранённое повторное чтение.</p>
    </template>
</template>
<script setup>
import {computed, getCurrentInstance, onMounted, ref} from 'vue';
import {yearReport} from './activityModel';
const props = defineProps({genres:{type:Map, required:true}});
defineEmits(['open']);
const api = getCurrentInstance().proxy.$root.api;
const year = ref(new Date().getFullYear()), rows = ref([]), busy = ref(true), error = ref('');
const labels = 'Янв Фев Мар Апр Май Июн Июл Авг Сен Окт Ноя Дек'.split(' ');
const years = computed(() => [...new Set([new Date().getFullYear(), ...rows.value.map(r => new Date(r.at * 1000).getFullYear())])].sort((a,b) => b - a));
const report = computed(() => yearReport(rows.value, year.value, props.genres));
const previous = computed(() => yearReport(rows.value, year.value - 1));
const delta = computed(() => report.value.count - previous.value.count);
onMounted(async() => {
    try { rows.value = (await api.activity('annual')).items; }
    catch (e) { error.value = e.message; }
    finally { busy.value = false; }
});
</script>
<style scoped>
.year-stats,.months,.rank { display:flex; gap:4px; justify-content:space-between; }
.year-stats { text-align:center; margin:1.2rem 0; flex-wrap:wrap; }
.year-stats div { flex:1; }
.year-stats strong { display:block; font-size:1.7rem; }
.months { align-items:end; font-size:clamp(10px,2.4vw,13px); gap:1px; }
.months div { flex:1; text-align:center; }
.months span { display:block; background:var(--q-primary); border-radius:4px 4px 0 0; margin:.25rem auto; width:70%; }
.year-lists { display:grid; grid-template-columns:repeat(auto-fit,minmax(185px,1fr)); gap:0 24px; }
.rank { padding:.35rem 0; border-bottom:1px solid #8884; overflow-wrap:anywhere; }
</style>
