const assert = require('node:assert/strict');
const {test} = require('node:test');
const {volumes, yearReport} = require('../client/components/Library/activityModel');
const {bind, defaults, supported} = require('../client/components/Reader/readerKeys');

test('Gaps are compact and different titles retain the same number', () => {
    const row = {number:1, title:'First', author:'A', channels:[]};
    const result = volumes([row, {...row,channels:['telegram'],percent:1}, {...row,title:'Other'},
        {...row,number:3}, {...row,number:4.5}, {...row,number:1000000000}]);
    assert.deepEqual(result.gaps, ['2','4–999999999']);
    assert.equal(result.groups.length, 5);
    assert.deepEqual(result.groups[0].channels,['telegram']);
    assert.equal(result.groups[0].read,true);
    assert.equal(result.groups[0].editions.length,2);
});
test('Annual totals use local calendar dates, authors, genres and repeated readings', () => {
    const item = (month,again = false) => ({uid:'x',at:new Date(2026,month,5).getTime() / 1000,again,author:'A:B:',genre:'sf:sf:'});
    const result = yearReport([item(11,true),item(0),item(-1)],2026,new Map([['sf','Фантастика']]));
    assert.equal(result.count,2);
    assert.equal(result.again,1);
    assert.equal(result.distinct,1);
    assert.equal(result.first.at,item(0).at);
    assert.equal(result.last.at,item(11).at);
    assert.equal(result.months[0],1);
    assert.deepEqual(result.genres,[['Фантастика',2]]);
    assert.equal(result.authors.length,2);
});
test('Reader key assignments reject duplicates, system shortcuts and reserved keys', () => {
    assert.equal(bind(defaults,'next','Digit2').next,'Digit2');
    assert.equal(bind(defaults,'next','').next,'');
    assert.throws(() => bind(defaults,'next',defaults.back));
    assert.throws(() => bind(defaults,'search','Escape'));
    assert.equal(supported({code:'KeyF',ctrlKey:true}), false);
    assert.equal(supported({code:'KeyC',key:'с'}), true);
});
