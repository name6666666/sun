if _G._SunTrace==nil then
    local select,type,pcall,tostring,error=_G.select,_G.type,_G.pcall,_G.tostring,_G.error
    local unpack=_G.table and _G.table.unpack or _G.unpack
    local function pack(...)
        return {n=select('#',...),...}
    end
    local function message_of(err)
        if type(err)=='string' then return err end
        local ok,text=pcall(tostring,err)
        if ok then return text end
        return '<'..type(err)..'>'
    end
    local function write(line)
        local handle=_G.io and _G.io.stderr
        if handle~=nil and handle.write~=nil then handle:write(line,'\n') else _G.print(line) end
    end
    local function locate(source,line)
        local registry=_G._sun
        local entry=nil
        if registry~=nil and source~=nil then entry=registry[source] end
        if entry==nil or line==nil or line<1 then return nil end
        local transform=entry.transformLine
        local path=entry.path
        if type(transform)~='function' or type(path)~='string' then return nil end
        local sunline=transform(line)
        if sunline==nil then return nil end
        return path,sunline
    end
    local function where(info)
        local path,line=locate(info.source,info.currentline)
        if path~=nil then return path..':'..line end
        local raw=info.currentline
        if raw==nil or raw<0 then raw='?' end
        return info.short_src..':'..raw
    end
    local function name_of(info)
        local name=info.name
        if name==nil then return nil end
        if info.namewhat=='tail' then return 'function <tail call>' end
        if info.namewhat=='method' then return "method '"..name.."'" end
        return "function '"..name.."'"
    end
    local function describe(info,is_main)
        if is_main then return where(info)..': in main chunk' end
        if info.what=='C' then
            local name=name_of(info)
            if name==nil then return '[C]: in ?' end
            return '[C]: in '..name
        end
        local at=where(info)
        local name=name_of(info)
        if name~=nil then return at..': in '..name end
        local path,line=locate(info.source,info.linedefined)
        if path~=nil then return at..': in function <'..path..':'..line..'>' end
        return at..': in function <'..info.short_src..':'..info.linedefined..'>'
    end
    local function run(body,args)
        local function call()
            return pack(body(unpack(args,1,args.n)))
        end
        local function report(err)
            local stack={}
            local getinfo=_G.debug and _G.debug.getinfo
            if getinfo==nil then
                write('[sun] debug 库不可用（宿主没加载它）：行号只能给生成 Lua 的，拿不到 .sun 的；栈也取不到')
            end
            if getinfo~=nil then
                local level=2
                while true do
                    local info=getinfo(level,'Slnf')
                    if info==nil or info.func==call then break end
                    stack[#stack+1]=info
                    level=level+1
                end
            end
            local message=message_of(err)
            local at=nil
            local i=1
            while i<=#stack and at==nil do
                if stack[i].what~='C' then at=stack[i] end
                i=i+1
            end
            local text=message
            local fixed=err
            if at~=nil then
                local line=at.currentline
                if line~=nil and line>0 then
                    local prefix=at.short_src..':'..line..': '
                    if message:sub(1,#prefix)==prefix then
                        text=message:sub(#prefix+1)
                        fixed=where(at)..': '..text
                    end
                end
                write(where(at)..': '..text)
            else
                write(text)
            end
            write('stack traceback:')
            i=1
            while i<=#stack do
                write('\t'..describe(stack[i],stack[i].func==body))
                i=i+1
            end
            return fixed
        end
        local ok,res=xpcall(call,report)
        if not ok then error(res,0) end
        return unpack(res,1,res.n)
    end
    _G._SunTrace=run
end
