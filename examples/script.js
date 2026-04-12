import isNumber from 'https://cdn.jsdelivr.net/npm/is-number@7.0.0/+esm'
import * as datefns from 'https://cdn.jsdelivr.net/npm/date-fns/+esm'
import { nanoid } from 'https://cdn.jsdelivr.net/npm/nanoid/nanoid.js'

console.log(isNumber(1))
console.log(datefns.format(new Date(1776001599844), "'Date is a' yyyy-MM-dd"))
console.log(nanoid())

console.log(123)

const a = 42
const b = [1, 2.0, 3.1]

console.log(a)
console.log(b)
console.log("hello")

const str = "hello world"
console.log(str)

const strings = [
  "a",
  "b",
  "c"
]
console.log(strings)

function foo() {
  const a = "bar"
  const b = new TextEncoder().encode()
  const c = document.body
  return a
}

const href = window.location.href
console.log(href)
window.alert(window.location.href)
