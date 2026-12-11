if _G._SunEnum==nil then
    local E={}
    local getmt,rawget=_G.getmetatable,_G.rawget
    E.__index=E
    function E.init(self,number)
        self._sunEnumNumber=number
    end
    function E.value(self)
        return self._sunEnumNumber
    end
    function E.name(self)
        local cls=getmt(self)
        if cls==nil then return nil end
        return cls[self]
    end
    function E.__tostring(self)
        local cls=getmt(self)
        if cls==nil then return '_SunEnum' end
        local n=cls[self]
        if n~=nil then return (cls._sunEnumType or '?')..'.'..n end
        local t=rawget(self,'_sunEnumType')
        if t~=nil then return '<enum '..t..'>' end
        return '_SunEnum'
    end
    _G._SunEnum=E
end
