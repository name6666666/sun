if _G._SunArray==nil then
    local A={}
    local rawset,type,error,select,setmt,tsort,tconcat,tostring=_G.rawset,_G.type,_G.error,_G.select,_G.setmetatable,_G.table.sort,_G.table.concat,_G.tostring
    A.__index=A
    A.__sun_len=0
    local function next_index(t,i)
        i=i+1
        if i>=t.__sun_len then return nil end
        return i,t[i]
    end
    function A:push(...)
        local n=self.__sun_len
        local argc=select('#',...)
        if argc==1 then
            rawset(self,n,(...))
            self.__sun_len=n+1
        elseif argc>1 then
            for i=1,argc do
                rawset(self,n,(select(i,...)))
                n=n+1
            end
            self.__sun_len=n
        end
        return self.__sun_len
    end
    function A:pop()
        local n=self.__sun_len
        if n==0 then return nil end
        n=n-1
        local v=self[n]
        rawset(self,n,nil)
        self.__sun_len=n
        return v
    end
    function A:shift()
        local n=self.__sun_len
        if n==0 then return nil end
        local v=self[0]
        for i=1,n-1 do rawset(self,i-1,self[i]) end
        rawset(self,n-1,nil)
        self.__sun_len=n-1
        return v
    end
    function A:unshift(...)
        local n=self.__sun_len
        local argc=select('#',...)
        if argc==0 then return n end
        for i=n-1,0,-1 do rawset(self,i+argc,self[i]) end
        for i=1,argc do rawset(self,i-1,(select(i,...))) end
        self.__sun_len=n+argc
        return self.__sun_len
    end
    function A:insert(index,value)
        local n=self.__sun_len
        if index==nil then index=n end
        if index<0 then index=n+index end
        if index<0 then index=0 elseif index>n then index=n end
        for i=n-1,index,-1 do rawset(self,i+1,self[i]) end
        rawset(self,index,value)
        self.__sun_len=n+1
        return self
    end
    function A:remove(index)
        local n=self.__sun_len
        if n==0 then return nil end
        if index==nil then index=n-1 end
        if index<0 then index=n+index end
        if index<0 or index>=n then return nil end
        local v=self[index]
        for i=index+1,n-1 do rawset(self,i-1,self[i]) end
        rawset(self,n-1,nil)
        self.__sun_len=n-1
        return v
    end
    function A:swapRemove(index)
        local n=self.__sun_len
        if n==0 then return nil end
        if index==nil then index=n-1 end
        if index<0 then index=n+index end
        if index<0 or index>=n then return nil end
        local v=self[index]
        n=n-1
        if index~=n then rawset(self,index,self[n]) end
        rawset(self,n,nil)
        self.__sun_len=n
        return v
    end
    function A:splice(start,deleteCount,...)
        local n=self.__sun_len
        if start==nil then start=0 end
        if start<0 then start=n+start end
        if start<0 then start=0 elseif start>n then start=n end
        if deleteCount==nil then deleteCount=n-start end
        if deleteCount<0 then deleteCount=0 elseif start+deleteCount>n then deleteCount=n-start end
        local argc=select('#',...)
        local removed={__sun_len=deleteCount}
        for i=0,deleteCount-1 do removed[i]=self[start+i] end
        local d=argc-deleteCount
        if d>0 then
            for i=n-1,start+deleteCount,-1 do rawset(self,i+d,self[i]) end
        elseif d<0 then
            for i=start+deleteCount,n-1 do rawset(self,i+d,self[i]) end
            for i=n+d,n-1 do rawset(self,i,nil) end
        end
        for i=1,argc do rawset(self,start+i-1,(select(i,...))) end
        self.__sun_len=n+d
        return setmt(removed,A)
    end
    function A:slice(from,to)
        local n=self.__sun_len
        if from==nil then from=0 end
        if from<0 then from=n+from end
        if from<0 then from=0 elseif from>n then from=n end
        if to==nil then to=n end
        if to<0 then to=n+to end
        if to<from then to=from elseif to>n then to=n end
        local out={__sun_len=to-from}
        for i=from,to-1 do out[i-from]=self[i] end
        return setmt(out,A)
    end
    function A:concat(...)
        local n=self.__sun_len
        local out={}
        local m=0
        for i=0,n-1 do out[m]=self[i] m=m+1 end
        for k=1,select('#',...) do
            local o=(select(k,...))
            if type(o)=='table' then
                local ol=o.__sun_len
                if ol==nil then
                    for i=1,#o do out[m]=o[i] m=m+1 end
                else
                    for i=0,ol-1 do out[m]=o[i] m=m+1 end
                end
            elseif o~=nil then
                out[m]=o m=m+1
            end
        end
        out.__sun_len=m
        return setmt(out,A)
    end
    function A:append(...)
        local n=self.__sun_len
        for k=1,select('#',...) do
            local o=(select(k,...))
            if type(o)=='table' then
                local ol=o.__sun_len
                if ol==nil then
                    for i=1,#o do rawset(self,n,o[i]) n=n+1 end
                else
                    for i=0,ol-1 do rawset(self,n,o[i]) n=n+1 end
                end
            elseif o~=nil then
                rawset(self,n,o) n=n+1
            end
        end
        self.__sun_len=n
        return self
    end
    function A:join(sep)
        local n=self.__sun_len
        if n==0 then return '' end
        if sep==nil then sep=',' end
        local buf={}
        for i=0,n-1 do buf[i+1]=tostring(self[i]) end
        return tconcat(buf,sep)
    end
    function A:indexOf(value,from)
        local n=self.__sun_len
        if from==nil then from=0 end
        if from<0 then from=n+from end
        if from<0 then from=0 end
        for i=from,n-1 do if self[i]==value then return i end end
        return -1
    end
    function A:lastIndexOf(value,from)
        local n=self.__sun_len
        if from==nil then from=n-1 end
        if from<0 then from=n+from end
        if from>n-1 then from=n-1 end
        for i=from,0,-1 do if self[i]==value then return i end end
        return -1
    end
    function A:includes(value) return self:indexOf(value)>=0 end
    function A:reverse()
        local i,j=0,self.__sun_len-1
        while i<j do
            local v=self[i]
            rawset(self,i,self[j])
            rawset(self,j,v)
            i=i+1
            j=j-1
        end
        return self
    end
    function A:sort(cmp)
        local n=self.__sun_len
        if n<2 then return self end
        local t={}
        for i=0,n-1 do t[i+1]=self[i] end
        if cmp then tsort(t,cmp) else tsort(t) end
        for i=0,n-1 do rawset(self,i,t[i+1]) end
        return self
    end
    function A:map(fn)
        local n=self.__sun_len
        local out={__sun_len=n}
        for i=0,n-1 do out[i]=fn(self[i],i,self) end
        return setmt(out,A)
    end
    function A:filter(fn)
        local n=self.__sun_len
        local out={}
        local m=0
        for i=0,n-1 do
            local v=self[i]
            if fn(v,i,self) then out[m]=v m=m+1 end
        end
        out.__sun_len=m
        return setmt(out,A)
    end
    function A:reduce(fn,init)
        local n=self.__sun_len
        local acc=init
        local start=0
        if acc==nil then
            if n==0 then return nil end
            acc=self[0]
            start=1
        end
        for i=start,n-1 do acc=fn(acc,self[i],i,self) end
        return acc
    end
    function A:forEach(fn)
        local n=self.__sun_len
        for i=0,n-1 do fn(self[i],i,self) end
        return self
    end
    function A:find(fn)
        local n=self.__sun_len
        for i=0,n-1 do
            local v=self[i]
            if fn(v,i,self) then return v,i end
        end
        return nil,-1
    end
    function A:findIndex(fn)
        local n=self.__sun_len
        for i=0,n-1 do if fn(self[i],i,self) then return i end end
        return -1
    end
    function A:some(fn)
        local n=self.__sun_len
        for i=0,n-1 do if fn(self[i],i,self) then return true end end
        return false
    end
    function A:every(fn)
        local n=self.__sun_len
        for i=0,n-1 do if not fn(self[i],i,self) then return false end end
        return true
    end
    function A:fill(value,from,to)
        local n=self.__sun_len
        if from==nil then from=0 end
        if from<0 then from=n+from end
        if from<0 then from=0 end
        if to==nil then to=n end
        if to<0 then to=n+to end
        if to>n then to=n end
        for i=from,to-1 do rawset(self,i,value) end
        return self
    end
    function A:clear()
        local n=self.__sun_len
        for i=0,n-1 do rawset(self,i,nil) end
        self.__sun_len=0
        return self
    end
    function A:copy()
        local n=self.__sun_len
        local out={__sun_len=n}
        for i=0,n-1 do out[i]=self[i] end
        return setmt(out,A)
    end
    function A:first() return self[0] end
    function A:last()
        local n=self.__sun_len
        if n==0 then return nil end
        return self[n-1]
    end
    function A:isEmpty() return self.__sun_len==0 end
    function A:len() return self.__sun_len end
    function A:iter() return next_index,self,-1 end
    function A:each()
        local i=-1
        return function()
            i=i+1
            if i>=self.__sun_len then return nil end
            return self[i]
        end
    end
    function A:toTable()
        local n=self.__sun_len
        local out={}
        for i=0,n-1 do out[i+1]=self[i] end
        return out
    end
    local P={}
    local proxied=setmt({},{__mode='k'})
    local bound=setmt({},{__mode='k'})
    function A:proxy()
        local t={}
        proxied[t]=self
        return setmt(t,P)
    end
    function A:__newindex(key,value)
        if type(key)=='number' then
            error('_SunArray: cannot add an element by index; use push() instead',2)
        end
        rawset(self,key,value)
    end
    function A:__tostring() return '_SunArray('..self.__sun_len..')' end
    A.__len=A.len
    function P.__index(t,k)
        local a=proxied[t]
        if type(k)=='number' then
            if k<1 then return nil end
            return a[k-1]
        end
        local v=a[k]
        if type(v)~='function' then return v end
        local cache=bound[t]
        if cache==nil then cache={} bound[t]=cache end
        local f=cache[k]
        if f==nil then
            f=function(_,...) return v(a,...) end
            cache[k]=f
        end
        return f
    end
    function P.__newindex(t,k,v)
        local a=proxied[t]
        if type(k)=='number' then
            if k<1 then error('_SunArrayProxy: index must be >= 1 (the proxy is 1-based)',2) end
            rawset(a,k-1,v)
            if k>a.__sun_len then a.__sun_len=k end
            return
        end
        rawset(a,k,v)
    end
    function P.__len(t) return proxied[t].__sun_len end
    function P.__pairs(t)
        local a=proxied[t]
        local i=1
        return function()
            local n=a.__sun_len
            if i>n then return nil end
            local k=i
            i=i+1
            return k,a[k-1]
        end
    end
    P.__ipairs=P.__pairs
    function P.__tostring(t) return 'SunArrayProxy('..proxied[t].__sun_len..')' end
    _G._SunArrayProxy=P
    _G._SunArray=A
end
