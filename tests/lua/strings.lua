for _,p in ipairs{"^%s*(.-)%s*$","(%a+)%s(%a+)","%b()","[%w_]+","%f[%w]%w+"} do print(p,("  hello world (a(b)c) x_1 "):match(p)) end
print(("%5d|%-8s|%08.3f|%+d|%g|%e|%c|%%|%i"):format(42,"ab",3.14159,7,1e20,12345.678,65,9))
print(("abc"):byte(1,-1),("x"):rep(3,","),("hello"):sub(-3,-2),("a.b.c"):gsub("%.","/"))
print(tostring(1e100),2^63,math.maxinteger,math.mininteger,0x10p2,1/3,100//1e0,tonumber("0x1F"),tonumber("zz",36),tonumber("8",8))
print(string.unpack("<I2 s1 d",string.pack("<I2 s1 d",513,"hey",2.5)))
