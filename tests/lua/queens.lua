local N,c=8,0 local function ok(a,n,k) for i=1,n-1 do if a[i]==k or a[i]-i==k-n or a[i]+i==k+n then return false end end return true end
local function add(a,n) if n>N then c=c+1 else for k=1,N do if ok(a,n,k) then a[n]=k add(a,n+1) end end end end add({},1) print(c)
