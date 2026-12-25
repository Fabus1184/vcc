local V={} V.__index=V local function v(x,y) return setmetatable({x=x,y=y},V) end
V.__add=function(a,b) return v(a.x+b.x,a.y+b.y) end V.__eq=function(a,b) return a.x==b.x and a.y==b.y end V.__lt=function(a,b) return a.x<b.x end V.__le=function(a,b) return a.x<=b.x end
V.__unm=function(a) return v(-a.x,-a.y) end V.__len=function() return 2 end V.__concat=function(a,b) return "cat" end V.__tostring=function(a) return "("..a.x..","..a.y..")" end V.__newindex=function(t,k,x) rawset(t,k,x*2) end
local a,b=v(1,2),v(3,4) a.z=5 print(tostring(a+b),a==v(1,2),a<b,a<=b,a>b,tostring(-a),#a,a.."x",a.z)
local t={} for i=1,1000 do t[i]=i end for i=1,1000,2 do t[i]=nil end local n=0 for _ in pairs(t) do n=n+1 end print(n)
print(table.concat(table.move({1,2,3},1,3,2,{9}),","),table.unpack({1,2,3},2),table.pack(1,nil,3).n) local q={5,3,1} table.sort(q,function(a,b) return a>b end) table.insert(q,2,9) print(table.remove(q,1),table.concat(q," "))
goto e do print"no" end ::e:: for i=3,1,-1 do for j=1,3 do if j==2 then goto c end io.write(i,j," ") ::c:: end end print()
