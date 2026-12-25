local function f(n) return n==0 and error("deep") or f(n-1)+1 end print(pcall(f,50)) print(xpcall(f,function(m) return "H:"..m end,3))
print(pcall(function() return {}<{} end)) print(pcall(function() return #5 end)) print(pcall(function() return "a"+1 end)) print(pcall(function() return 1.5|1 end)) print(select(2,pcall(function() local function r() return r()+1 end return r() end)):sub(1,40))
print(load("for")) print(load("x = 'abc")) print(load("goto nope")) print(load("local x <const> = 1; x = 2")) print(debug.traceback("tb",1):match("stack traceback"))
