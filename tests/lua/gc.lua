for _,m in ipairs{"incremental","generational"} do collectgarbage(m) local k={} for i=1,200000 do k[i%1000+1]={i,tostring(i),function() return i end} end local s=0 for i=1,1000 do s=s+k[i][3]() end print(m,s) end
local n=0 for i=1,50 do setmetatable({},{__gc=function() n=n+1 end}) end collectgarbage() collectgarbage() print(n) print(collectgarbage("count")<20000)
