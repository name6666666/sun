if _G._SunArray==nil then
    local A={}
    local rawset,type,error,select,setmt,tsort,tconcat,tostring=_G.rawset,_G.type,_G.error,_G.select,_G.setmetatable,_G.table.sort,_G.table.concat,_G.tostring
    A.__index=A
    A.__sun_len=0
    local function next_index(t,i)
        i=i+1
        if i>t.__sun_len then return nil end
        return i,t[i]
    end
    function A:push(...)
        local n=self.__sun_len
        local argc=select('#',...)
        if argc==1 then
            n=n+1
            rawset(self,n,(...))
        elseif argc>1 then
            for i=1,argc do
                n=n+1
                rawset(self,n,(select(i,...)))
            end
        end
        self.__sun_len=n
        return n
    end
    function A:pop()
        local n=self.__sun_len
        if n==0 then return nil end
        local v=self[n]
        rawset(self,n,nil)
        self.__sun_len=n-1
        return v
    end
    function A:shift()
        local n=self.__sun_len
        if n==0 then return nil end
        local v=self[1]
        for i=2,n do rawset(self,i-1,self[i]) end
        rawset(self,n,nil)
        self.__sun_len=n-1
        return v
    end
    function A:unshift(...)
        local n=self.__sun_len
        local argc=select('#',...)
        if argc==0 then return n end
        for i=n,1,-1 do rawset(self,i+argc,self[i]) end
        for i=1,argc do rawset(self,i,(select(i,...))) end
        self.__sun_len=n+argc
        return self.__sun_len
    end
    function A:insert(index,value)
        local n=self.__sun_len
        if index==nil then index=n+1 end
        if index<0 then index=n+index+1 end
        if index<1 then index=1 elseif index>n+1 then index=n+1 end
        for i=n,index,-1 do rawset(self,i+1,self[i]) end
        rawset(self,index,value)
        self.__sun_len=n+1
        return self
    end
    function A:remove(index)
        local n=self.__sun_len
        if n==0 then return nil end
        if index==nil then index=n end
        if index<0 then index=n+index+1 end
        if index<1 or index>n then return nil end
        local v=self[index]
        for i=index+1,n do rawset(self,i-1,self[i]) end
        rawset(self,n,nil)
        self.__sun_len=n-1
        return v
    end
    function A:swapRemove(index)
        local n=self.__sun_len
        if n==0 then return nil end
        if index==nil then index=n end
        if index<0 then index=n+index+1 end
        if index<1 or index>n then return nil end
        local v=self[index]
        if index~=n then rawset(self,index,self[n]) end
        rawset(self,n,nil)
        self.__sun_len=n-1
        return v
    end
    function A:splice(start,deleteCount,...)
        local n=self.__sun_len
        if start==nil then start=1 end
        if start<0 then start=n+start+1 end
        if start<1 then start=1 elseif start>n+1 then start=n+1 end
        if deleteCount==nil then deleteCount=n-start+1 end
        if deleteCount<0 then deleteCount=0 elseif start-1+deleteCount>n then deleteCount=n-start+1 end
        local argc=select('#',...)
        local removed={__sun_len=deleteCount}
        for i=1,deleteCount do removed[i]=self[start+i-1] end
        local d=argc-deleteCount
        if d>0 then
            for i=n,start+deleteCount,-1 do rawset(self,i+d,self[i]) end
        elseif d<0 then
            for i=start+deleteCount,n do rawset(self,i+d,self[i]) end
            for i=n+d+1,n do rawset(self,i,nil) end
        end
        for i=1,argc do rawset(self,start+i-1,(select(i,...))) end
        self.__sun_len=n+d
        return setmt(removed,A)
    end
    function A:slice(from,to)
        local n=self.__sun_len
        if from==nil then from=1 end
        if from<0 then from=n+from+1 end
        if from<1 then from=1 elseif from>n+1 then from=n+1 end
        if to==nil then to=n+1 end
        if to<0 then to=n+to+1 end
        if to<from then to=from elseif to>n+1 then to=n+1 end
        local out={__sun_len=to-from}
        for i=from,to-1 do out[i-from+1]=self[i] end
        return setmt(out,A)
    end
    function A:concat(...)
        local n=self.__sun_len
        local out={}
        local m=0
        for i=1,n do m=m+1 out[m]=self[i] end
        for k=1,select('#',...) do
            local o=(select(k,...))
            if type(o)=='table' then
                local ol=o.__sun_len
                if ol==nil then
                    for i=1,#o do m=m+1 out[m]=o[i] end
                else
                    for i=1,ol do m=m+1 out[m]=o[i] end
                end
            elseif o~=nil then
                m=m+1 out[m]=o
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
                    for i=1,#o do n=n+1 rawset(self,n,o[i]) end
                else
                    for i=1,ol do n=n+1 rawset(self,n,o[i]) end
                end
            elseif o~=nil then
                n=n+1 rawset(self,n,o)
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
        for i=1,n do buf[i]=tostring(self[i]) end
        return tconcat(buf,sep)
    end
    function A:indexOf(value,from)
        local n=self.__sun_len
        if from==nil then from=1 end
        if from<0 then from=n+from+1 end
        if from<1 then from=1 end
        for i=from,n do if self[i]==value then return i end end
        return -1
    end
    function A:lastIndexOf(value,from)
        local n=self.__sun_len
        if from==nil then from=n end
        if from<0 then from=n+from+1 end
        if from>n then from=n end
        for i=from,1,-1 do if self[i]==value then return i end end
        return -1
    end
    function A:includes(value) return self:indexOf(value)>0 end
    function A:reverse()
        local i,j=1,self.__sun_len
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
        for i=1,n do t[i]=self[i] end
        if cmp then tsort(t,cmp) else tsort(t) end
        for i=1,n do rawset(self,i,t[i]) end
        return self
    end
    function A:map(fn)
        local n=self.__sun_len
        local out={__sun_len=n}
        for i=1,n do out[i]=fn(self[i],i,self) end
        return setmt(out,A)
    end
    function A:filter(fn)
        local n=self.__sun_len
        local out={}
        local m=0
        for i=1,n do
            local v=self[i]
            if fn(v,i,self) then m=m+1 out[m]=v end
        end
        out.__sun_len=m
        return setmt(out,A)
    end
    function A:reduce(fn,init)
        local n=self.__sun_len
        local acc=init
        local start=1
        if acc==nil then
            if n==0 then return nil end
            acc=self[1]
            start=2
        end
        for i=start,n do acc=fn(acc,self[i],i,self) end
        return acc
    end
    function A:forEach(fn)
        local n=self.__sun_len
        for i=1,n do fn(self[i],i,self) end
        return self
    end
    function A:find(fn)
        local n=self.__sun_len
        for i=1,n do
            local v=self[i]
            if fn(v,i,self) then return v,i end
        end
        return nil,-1
    end
    function A:findIndex(fn)
        local n=self.__sun_len
        for i=1,n do if fn(self[i],i,self) then return i end end
        return -1
    end
    function A:some(fn)
        local n=self.__sun_len
        for i=1,n do if fn(self[i],i,self) then return true end end
        return false
    end
    function A:every(fn)
        local n=self.__sun_len
        for i=1,n do if not fn(self[i],i,self) then return false end end
        return true
    end
    function A:fill(value,from,to)
        local n=self.__sun_len
        if from==nil then from=1 end
        if from<0 then from=n+from+1 end
        if from<1 then from=1 end
        if to==nil then to=n+1 end
        if to<0 then to=n+to+1 end
        if to>n+1 then to=n+1 end
        for i=from,to-1 do rawset(self,i,value) end
        return self
    end
    function A:clear()
        local n=self.__sun_len
        for i=1,n do rawset(self,i,nil) end
        self.__sun_len=0
        return self
    end
    function A:copy()
        local n=self.__sun_len
        local out={__sun_len=n}
        for i=1,n do out[i]=self[i] end
        return setmt(out,A)
    end
    function A:first() return self[1] end
    function A:last()
        local n=self.__sun_len
        if n==0 then return nil end
        return self[n]
    end
    function A:isEmpty() return self.__sun_len==0 end
    function A:len() return self.__sun_len end
    function A:iter() return next_index,self,0 end
    function A:each()
        local i=0
        return function()
            i=i+1
            if i>self.__sun_len then return nil end
            return self[i]
        end
    end
    function A:toTable()
        local n=self.__sun_len
        local out={}
        for i=1,n do out[i]=self[i] end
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
        if type(k)=='number' then return a[k] end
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
            rawset(a,k,v)
            if k>a.__sun_len then a.__sun_len=k end
            return
        end
        rawset(a,k,v)
    end
    function P.__len(t) return proxied[t].__sun_len end
    function P.__pairs(t)
        local a=proxied[t]
        local i=0
        return function()
            i=i+1
            if i>a.__sun_len then return nil end
            return i,a[i]
        end
    end
    P.__ipairs=P.__pairs
    function P.__tostring(t) return 'SunArrayProxy('..proxied[t].__sun_len..')' end
    _G._SunArrayProxy=P
    _G._SunArray=A
end
