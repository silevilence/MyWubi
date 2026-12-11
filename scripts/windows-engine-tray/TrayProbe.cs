using System;
using System.Runtime.InteropServices;
using System.Text;

public static class TrayProbe {
    [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] struct Identifier { public int Size; public IntPtr Window; public uint Id; public Guid Guid; }
    [DllImport("shell32")] static extern int Shell_NotifyIconGetRect(ref Identifier id,out Rect rect);
    [DllImport("user32",CharSet=CharSet.Unicode)] static extern IntPtr FindWindowEx(IntPtr parent,IntPtr after,string cls,string title);
    [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr window,out uint process);
    public static IntPtr FindOwnedWindow(uint pid,string cls,string title) {
        IntPtr w=IntPtr.Zero;
        while((w=FindWindowEx(IntPtr.Zero,w,cls,title))!=IntPtr.Zero) {
            uint owner; GetWindowThreadProcessId(w,out owner);
            if(owner==pid)return w;
        }
        return IntPtr.Zero;
    }
    [DllImport("user32")] static extern bool PostMessage(IntPtr w,uint m,IntPtr p,IntPtr l);
    [DllImport("user32")] static extern bool SetForegroundWindow(IntPtr w);
    [DllImport("user32")] static extern bool SetCursorPos(int x,int y);
    [DllImport("user32")] static extern void mouse_event(uint flags,uint x,uint y,uint data,UIntPtr info);
    [DllImport("user32")] static extern IntPtr SendMessage(IntPtr w,uint m,IntPtr p,IntPtr l);
    [DllImport("user32",CharSet=CharSet.Unicode)] static extern int GetMenuString(IntPtr menu,uint item,StringBuilder text,int length,uint flags);
    [DllImport("user32")] static extern bool GetMenuItemRect(IntPtr w,IntPtr menu,uint item,out Rect rect);
    public static bool HasIcon(IntPtr w) {
        var id = new Identifier {Size=Marshal.SizeOf(typeof(Identifier)),Window=w,Id=1}; Rect r;
        return Shell_NotifyIconGetRect(ref id,out r)==0 && r.Right>r.Left;
    }
    public static void OpenMenu(IntPtr w) {
        SetForegroundWindow(w);
        if(!PostMessage(w,0x8000+40,new IntPtr(1),new IntPtr(0x205)))throw new Exception("Tray callback failed");
    }
    [DllImport("user32")] static extern int GetMenuItemCount(IntPtr menu);
    public static bool ClickItem(uint pid,string label) {
        IntPtr popup=FindOwnedWindow(pid,"#32768",null);
        if(popup==IntPtr.Zero)return false;
        IntPtr menu=SendMessage(popup,0x1e1,IntPtr.Zero,IntPtr.Zero);
        int count=GetMenuItemCount(menu);
        for(uint i=0;i<count;i++){
            var name=new StringBuilder(128); GetMenuString(menu,i,name,128,0x400);
            Rect r;
            if(name.ToString()!=label || !GetMenuItemRect(IntPtr.Zero,menu,i,out r))continue;
            SetCursorPos((r.Left+r.Right)/2,(r.Top+r.Bottom)/2);
            mouse_event(2,0,0,0,UIntPtr.Zero);mouse_event(4,0,0,0,UIntPtr.Zero);return true;
        }
        return false;
    }
}
