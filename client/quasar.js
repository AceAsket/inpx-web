import 'quasar/dist/quasar.css';
import {
    Quasar, QLinearProgress, QInput, QBtn, QBtnToggle, QIcon, QTabs, QTab,
    QItem, QItemSection, QItemLabel, QTooltip, QCheckbox, QToggle, QSelect, QPopupProxy,
    QDate, QDialog, QTree, QOptionGroup, QKnob, QCard, QCardSection, QCardActions,
    QChip, QSpace, QSpinner, Ripple, ClosePopup, Dark, Notify,
} from 'quasar';
import lang from 'quasar/lang/ru';
import {lineAwesomeIconMapFn, svgLineAwesomeIconSet} from './lineAwesomeSvg.js';

const components = {
    QLinearProgress, QInput, QBtn, QBtnToggle, QIcon, QTabs, QTab,
    QItem, QItemSection, QItemLabel, QTooltip, QCheckbox, QToggle, QSelect,
    QPopupProxy, QDate, QDialog, QTree, QOptionGroup, QKnob,
    QCard, QCardSection, QCardActions, QChip, QSpace, QSpinner,
};

export default {
    quasar: Quasar,
    options: {
        config: {
            iconMapFn: lineAwesomeIconMapFn,
        },
        iconSet: svgLineAwesomeIconSet,
        components,
        directives: {Ripple, ClosePopup},
        plugins: {Dark, Notify},
        lang,
    },
    init: () => {
        Quasar.iconSet.set(svgLineAwesomeIconSet);
    },
};
