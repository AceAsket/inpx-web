const js = require('@eslint/js');
const vue = require('eslint-plugin-vue');
const jsdoc = require('eslint-plugin-jsdoc');
const globals = require('globals');

module.exports = [
    js.configs.recommended,
    ...vue.configs['flat/recommended'],
    {
        languageOptions: {
            globals: {
                ...globals.browser,
                ...globals.node,
                __INPX_WEB_BUILD_ID__: 'readonly',
                __INPX_WEB_VERSION__: 'readonly',
                LM_OK: 'readonly',
                LM_INFO: 'readonly',
                LM_WARN: 'readonly',
                LM_ERR: 'readonly',
                LM_FATAL: 'readonly',
                LM_TOTAL: 'readonly',
            },
        },
        plugins: {jsdoc},
        settings: {jsdoc: {tagNamePreference: {returns: 'return'}}},
        rules: {
            // Preserve the ESLint 8 policy for unused catch bindings. Surface
            // new recommended checks as warnings until existing sites are fixed.
            'no-unused-vars': ['error', {caughtErrors: 'none'}],
            'no-useless-assignment': 'warn',
            'preserve-caught-error': 'warn',
            'vue/html-indent': ['warn', 4, {alignAttributesVertically: false}],
            'vue/max-attributes-per-line': 'off',
            'vue/html-self-closing': 'off',
            'vue/no-v-html': 'warn',
            'vue/no-v-model-argument': 'off',
            'space-before-function-paren': ['error', 'never'],
            'jsdoc/check-tag-names': 'error',
            'jsdoc/check-param-names': 'error',
            'jsdoc/require-param': 'error',
            'jsdoc/require-param-type': 'error',
            'jsdoc/require-param-description': 'error',
            'jsdoc/require-returns-type': 'error',
            'jsdoc/require-returns-description': 'error',
            'max-len': ['warn', 200, 4, {ignoreComments: true}],
        },
    },
];
