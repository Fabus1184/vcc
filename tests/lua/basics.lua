local function fib(n) if n < 2 then return n end return fib(n-1) + fib(n-2) end
print(fib(20), 7 // 2, 7 % -3, 2^10, 10 / 4, 3 | 4, "a" .. 1)
local t = {}
for i = 1, 200 do t[i] = (i * 7919) % 211 end
table.sort(t)
print(#t, t[1], t[100], t[200], table.concat(t, ",", 1, 5))
local count = {}
for w in ("the quick brown the lazy the quick"):gmatch("%a+") do count[w] = (count[w] or 0) + 1 end
print(count.the, count.quick, count.lazy)
local A = setmetatable({}, {__index = function(_, k) return k .. "!" end, __call = function(_, x) return x * 2 end})
print(A.foo, A(21))
print(pcall(error, "oops"), select("#", 1, 2, 3))
local co = coroutine.wrap(function() for i = 1, 3 do coroutine.yield(i * i) end end)
print(co(), co(), co())
print(string.format("%5.2f|%-5d|%x|%q", math.pi, 42, 255, "x\ny"), ("abc"):rep(2):upper():reverse())
for i = 1, 20000 do local x = {i} end
collectgarbage()
goto done
print("skipped")
::done::
print(math.floor(-3.5), math.max(1, 5, 3), tostring(nil), #"xyz")
