const path = require('path');
const DefinePlugin = require('webpack').DefinePlugin;
const { VueLoaderPlugin } = require('vue-loader');
const CopyWebpackPlugin = require('copy-webpack-plugin');

const appdir = require('./appdir');
const pckg = require('../package.json');

const clientDir = path.resolve(__dirname, '../client');
const pdfDir = path.dirname(require.resolve('pdfjs-dist/package.json'));
const pdfPath = 'pdfjs-' + require('pdfjs-dist/package.json').version;

module.exports = {
    resolve: {
        alias: {
            ws: false,
        }
    },
    entry: [`${clientDir}/main.js`],
    output: {
        publicPath: `/${appdir}/`,
        clean: true
    },

    module: {
        rules: [
            {
                test: /\.vue$/,
                loader: 'vue-loader',
            },
            {
                test: /\.js$/,
                loader: 'babel-loader',
                exclude: /node_modules/,
                options: {
                    presets: [['@babel/preset-env', { targets: { esmodules: true } }]],
                    plugins: [
                        ['@babel/plugin-proposal-decorators', { legacy: true }]
                    ]
                }
            },
            {
                test: /\.(gif|png)$/,
                type: 'asset/inline',
            },
            {
                test: /\.jpg$/,
                type: 'asset/resource',
                generator: {
                    filename: 'images/[name]-[hash:6][ext]'
                },
            },

            {
                test: /\.(ttf|eot|woff|woff2)$/,
                type: 'asset/resource',
                generator: {
                    filename: 'fonts/[name]-[hash:6][ext]'
                },
            },
        ]
    },

    plugins: [
        // Keep the PDF runtime out of the catalogue's vendor bundle. Serve all
        // worker dependencies locally, including JPX/JBIG2 fallbacks for strict CSPs.
        new CopyWebpackPlugin({patterns: [
            ...['pdf', 'pdf.worker'].map(name => ({
                from: path.join(pdfDir, 'legacy/build', name + '.min.mjs'),
                to: pdfPath + '/' + name + '.js', info: {minimized: true},
            })),
            {from: path.join(pdfDir, 'LICENSE'), to: pdfPath + '/LICENSE.txt'},
            ...['cmaps','standard_fonts'].map(name => ({
                from: path.join(pdfDir, name), to: pdfPath + '/' + name,
                info: {minimized: true},
            })),
            // With useWasm:false the worker still imports the JS decoders
            // for scanned pages from wasmUrl. CMaps and fonts are independent.
            ...['jbig2_nowasm_fallback.js','openjpeg_nowasm_fallback.js',
                'LICENSE_JBIG2','LICENSE_OPENJPEG','LICENSE_PDFJS_JBIG2','LICENSE_PDFJS_OPENJPEG'].map(name => ({
                from: path.join(pdfDir, 'wasm', name), to: pdfPath + '/wasm/' + name,
                info: {minimized: true},
            })),
        ]}),
        new DefinePlugin({
            __INPX_PDF_PATH__: JSON.stringify(pdfPath),
            __INPX_WEB_VERSION__: JSON.stringify(pckg.version),
            __VUE_OPTIONS_API__: true,
            __VUE_PROD_DEVTOOLS__: false,
            __QUASAR_SSR__: false,
            __QUASAR_SSR_SERVER__: false,
            __QUASAR_SSR_CLIENT__: false,
            __QUASAR_VERSION__: false,
        }),
        new VueLoaderPlugin(),
    ]
};
