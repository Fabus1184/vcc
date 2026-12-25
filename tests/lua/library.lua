-- JSON round trip, closures, OOP, varargs, string library, integer/float rules, errors, gc, load
local function ser(v)
  if type(v) == "table" then
    local out, keys = {}, {}
    for k in pairs(v) do keys[#keys + 1] = k end
    table.sort(keys, function(a, b) return tostring(a) < tostring(b) end)
    for _, k in ipairs(keys) do out[#out + 1] = tostring(k) .. "=" .. ser(v[k]) end
    return "{" .. table.concat(out, ",") .. "}"
  end
  return type(v) == "string" and string.format("%q", v) or tostring(v)
end
print(ser({1, 2.5, "x\n", {a = true, b = {}}, z = -0.0}))
local Animal = {} Animal.__index = Animal
function Animal.new(n) return setmetatable({n = n}, Animal) end
function Animal:say(...) return self.n .. ":" .. select("#", ...) .. ":" .. table.concat({...}, "|") end
print(Animal.new("cat"):say("a", "b", 3))
print(7 // -2, -7 % 3, 7.5 // 2, 2^53 | 0, 1e15, 0x7fffffffffffffff + 1 == math.mininteger, "10" + 5, 3 == 3.0)
print(("key=val; k2=v2"):gsub("(%w+)=(%w+)", "%2=%1"), ("a,b,,c"):find(",,", 1, true), ("%d+"):len())
print(select(2, pcall(function() local x = nil; return x.y end)))
print(select(2, pcall(string.rep)), select(2, load("x = = 1")))
local n = 0; for i = 10, 1, -3 do n = n * 100 + i end print(n)
local t = setmetatable({}, {__mode = "k"}); for i = 1, 100 do t[{}] = i end collectgarbage() print(next(t))
print(load("local a, b = ... ; return a << b, a ~ b, ~a")(5, 3))
local s = {} for i = 1, 300 do s[#s + 1] = string.char(65 + i % 26) end print(#table.concat(s), table.unpack(s, 1, 5))
local ok, e = pcall(error, {code = 42}) print(ok, e.code)
print(string.pack("<i4", 100):byte(1, -1), utf8.char(228, 8364), utf8.len("äö"), os.time({year=2020,month=1,day=1,hour=12}) > 0)
local co = coroutine.create(function(a) local b = coroutine.yield(a + 1); error("in co " .. b) end)
print(coroutine.resume(co, 1)) print(coroutine.resume(co, 5)) print(coroutine.status(co))
do local x <close> = setmetatable({}, {__close = function() print("closed") end}) end
local sieve, c = {}, 0 for i = 2, 30000 do if not sieve[i] then c = c + 1 for j = i * i, 30000, i do sieve[j] = true end end end print(c)
