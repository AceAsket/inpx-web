<template>
    <Dialog v-model="dialogVisible">
        <template #header>
            <div class="row items-center">
                <div style="font-size: 110%">
                    Выбрать языки
                </div>
            </div>
        </template>

        <div class="column q-mt-xs overflow-auto no-wrap" style="width: 370px; max-width: 100%; padding: 0px 10px 10px 10px;">
            <div v-show="options.length" class="checkbox-tick-all">
                <q-checkbox :model-value="allSelected" label="Выбрать/снять все" toggle-order="ft" @update:model-value="selectAll" />
            </div>

            <q-option-group
                v-model="ticked"
                :options="options"
                type="checkbox"
                inline
            >
                <template #label="opt">
                    <div class="row items-center" style="width: 35px">
                        <span>{{ opt.label }}</span>
                    </div>
                </template>
            </q-option-group>
        </div>

        <template #footer>
            <q-btn class="q-px-md q-ml-sm" color="primary" dense no-caps @click="dialogVisible = false">
                OK
            </q-btn>
        </template>
    </Dialog>
</template>

<script setup>
import {computed} from 'vue';
import Dialog from '../../share/Dialog.vue';
import {languageOptions} from '../../Library/catalogLanguages';

const props = defineProps({langList: {type: Array, default: () => []}});
const dialogVisible = defineModel({type: Boolean});
const lang = defineModel('lang', {type: String, default: ''});
const options = computed(() => languageOptions(props.langList));
const ticked = computed({
    get: () => lang.value ? lang.value.split(',') : [],
    set: codes => {lang.value = codes.join(',');},
});
const allSelected = computed(() => {
    if (!ticked.value.length || !options.value.length) return false;
    return options.value.every(option => ticked.value.includes(option.value)) ? true : null;
});
function selectAll(checked) {
    ticked.value = checked ? options.value.map(option => option.value) : [];
}
</script>

<style scoped>
.checkbox-tick-all {
    border-bottom: 1px solid #bbbbbb;
    margin-bottom: 7px;
    padding: 5px 5px 2px 0px;
}

</style>
