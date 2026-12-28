//! Rust port of the original internal `win32dialog.dll` plugin
//! (`plugins/win32dialog.cpp`): the `WIN32Dialog` compatibility class with
//! its Windows constants, message box / colour picker helpers, custom-dialog
//! form semantics and nested helper classes (`Header`, `Items`, `Bitmap`,
//! `SolidBrush`, `DrawItem`, `Notify`, `Blob`).
//!
//! Like the reference compatibility layer, custom dialogs are driven through
//! platform prompts (text input / choice boxes) instead of real Win32 child
//! controls. In headless AutoTest runs prompts resolve to their defaults
//! (first button / unchanged input) so scripts continue deterministically.

use std::collections::HashMap;
use std::sync::Mutex;

use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{
    native_class, NativeState, ObjId, TjsThrow, Value, Vm,
};

// ---------------------------------------------------------------------------
// Constants (exposed as members of WIN32Dialog, matching the reference table)
// ---------------------------------------------------------------------------

macro_rules! int_const {
    ($f:ident, $v:expr) => {
        // Names intentionally mirror the Win32Dialog c_* constants.
        #[allow(non_snake_case)]
        fn $f(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
            Ok(Value::Integer($v))
        }
    };
}

macro_rules! str_const {
    ($f:ident, $v:expr) => {
        #[allow(non_snake_case)]
        fn $f(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
            Ok(Value::string($v))
        }
    };
}

int_const!(c_BUTTON, 128);
int_const!(c_EDIT, 129);
int_const!(c_STATIC, 130);
int_const!(c_LISTBOX, 131);
int_const!(c_SCROLLBAR, 132);
int_const!(c_COMBOBOX, 133);
int_const!(c_TCM_GETITEM, 4924);
int_const!(c_TCM_SETITEM, 4925);
int_const!(c_TCM_INSERTITEM, 4927);
int_const!(c_BLACK_BRUSH, 4);
int_const!(c_BM_CLICK, 245);
int_const!(c_BM_GETCHECK, 240);
int_const!(c_BM_GETIMAGE, 246);
int_const!(c_BM_GETSTATE, 242);
int_const!(c_BM_SETCHECK, 241);
int_const!(c_BM_SETDONTCLICK, 248);
int_const!(c_BM_SETIMAGE, 247);
int_const!(c_BM_SETSTATE, 243);
int_const!(c_BM_SETSTYLE, 244);
int_const!(c_BN_CLICKED, 0);
int_const!(c_BN_DBLCLK, 5);
int_const!(c_BN_DISABLE, 4);
int_const!(c_BN_DOUBLECLICKED, 5);
int_const!(c_BN_HILITE, 2);
int_const!(c_BN_KILLFOCUS, 7);
int_const!(c_BN_PAINT, 1);
int_const!(c_BN_PUSHED, 2);
int_const!(c_BN_SETFOCUS, 6);
int_const!(c_BN_UNHILITE, 3);
int_const!(c_BN_UNPUSHED, 3);
int_const!(c_BST_CHECKED, 1);
int_const!(c_BST_FOCUS, 8);
int_const!(c_BST_INDETERMINATE, 2);
int_const!(c_BST_PUSHED, 4);
int_const!(c_BST_UNCHECKED, 0);
int_const!(c_BS_3STATE, 5);
int_const!(c_BS_AUTO3STATE, 6);
int_const!(c_BS_AUTOCHECKBOX, 3);
int_const!(c_BS_AUTORADIOBUTTON, 9);
int_const!(c_BS_BITMAP, 128);
int_const!(c_BS_BOTTOM, 2048);
int_const!(c_BS_CENTER, 768);
int_const!(c_BS_CHECKBOX, 2);
int_const!(c_BS_DEFPUSHBUTTON, 1);
int_const!(c_BS_FLAT, 32768);
int_const!(c_BS_GROUPBOX, 7);
int_const!(c_BS_ICON, 64);
int_const!(c_BS_LEFT, 256);
int_const!(c_BS_LEFTTEXT, 32);
int_const!(c_BS_MULTILINE, 8192);
int_const!(c_BS_NOTIFY, 16384);
int_const!(c_BS_OWNERDRAW, 11);
int_const!(c_BS_PUSHBOX, 10);
int_const!(c_BS_PUSHBUTTON, 0);
int_const!(c_BS_PUSHLIKE, 4096);
int_const!(c_BS_RADIOBUTTON, 4);
int_const!(c_BS_RIGHT, 512);
int_const!(c_BS_RIGHTBUTTON, 32);
int_const!(c_BS_TEXT, 0);
int_const!(c_BS_TOP, 1024);
int_const!(c_BS_TYPEMASK, 15);
int_const!(c_BS_USERBUTTON, 8);
int_const!(c_BS_VCENTER, 3072);
int_const!(c_CBN_CLOSEUP, 8);
int_const!(c_CBN_DBLCLK, 2);
int_const!(c_CBN_DROPDOWN, 7);
int_const!(c_CBN_EDITCHANGE, 5);
int_const!(c_CBN_EDITUPDATE, 6);
int_const!(c_CBN_ERRSPACE, -1);
int_const!(c_CBN_KILLFOCUS, 4);
int_const!(c_CBN_SELCHANGE, 1);
int_const!(c_CBN_SELENDCANCEL, 10);
int_const!(c_CBN_SELENDOK, 9);
int_const!(c_CBN_SETFOCUS, 3);
int_const!(c_CBS_AUTOHSCROLL, 64);
int_const!(c_CBS_DISABLENOSCROLL, 2048);
int_const!(c_CBS_DROPDOWN, 2);
int_const!(c_CBS_DROPDOWNLIST, 3);
int_const!(c_CBS_HASSTRINGS, 512);
int_const!(c_CBS_LOWERCASE, 16384);
int_const!(c_CBS_NOINTEGRALHEIGHT, 1024);
int_const!(c_CBS_OEMCONVERT, 128);
int_const!(c_CBS_OWNERDRAWFIXED, 16);
int_const!(c_CBS_OWNERDRAWVARIABLE, 32);
int_const!(c_CBS_SIMPLE, 1);
int_const!(c_CBS_SORT, 256);
int_const!(c_CBS_UPPERCASE, 8192);
int_const!(c_CB_ADDSTRING, 323);
int_const!(c_CB_DELETESTRING, 324);
int_const!(c_CB_DIR, 325);
int_const!(c_CB_ERR, -1);
int_const!(c_CB_ERRSPACE, -2);
int_const!(c_CB_FINDSTRING, 332);
int_const!(c_CB_FINDSTRINGEXACT, 344);
int_const!(c_CB_GETCOMBOBOXINFO, 356);
int_const!(c_CB_GETCOUNT, 326);
int_const!(c_CB_GETCURSEL, 327);
int_const!(c_CB_GETDROPPEDCONTROLRECT, 338);
int_const!(c_CB_GETDROPPEDSTATE, 343);
int_const!(c_CB_GETDROPPEDWIDTH, 351);
int_const!(c_CB_GETEDITSEL, 320);
int_const!(c_CB_GETEXTENDEDUI, 342);
int_const!(c_CB_GETHORIZONTALEXTENT, 349);
int_const!(c_CB_GETITEMDATA, 336);
int_const!(c_CB_GETITEMHEIGHT, 340);
int_const!(c_CB_GETLBTEXT, 328);
int_const!(c_CB_GETLBTEXTLEN, 329);
int_const!(c_CB_GETLOCALE, 346);
int_const!(c_CB_GETTOPINDEX, 347);
int_const!(c_CB_INITSTORAGE, 353);
int_const!(c_CB_INSERTSTRING, 330);
int_const!(c_CB_LIMITTEXT, 321);
int_const!(c_CB_MSGMAX, 357);
int_const!(c_CB_MULTIPLEADDSTRING, 355);
int_const!(c_CB_OKAY, 0);
int_const!(c_CB_RESETCONTENT, 331);
int_const!(c_CB_SELECTSTRING, 333);
int_const!(c_CB_SETCURSEL, 334);
int_const!(c_CB_SETDROPPEDWIDTH, 352);
int_const!(c_CB_SETEDITSEL, 322);
int_const!(c_CB_SETEXTENDEDUI, 341);
int_const!(c_CB_SETHORIZONTALEXTENT, 350);
int_const!(c_CB_SETITEMDATA, 337);
int_const!(c_CB_SETITEMHEIGHT, 339);
int_const!(c_CB_SETLOCALE, 345);
int_const!(c_CB_SETTOPINDEX, 348);
int_const!(c_CB_SHOWDROPDOWN, 335);
int_const!(c_DC_HASDEFID, 21323);
int_const!(c_DLGC_BUTTON, 8192);
int_const!(c_DLGC_DEFPUSHBUTTON, 16);
int_const!(c_DLGC_HASSETSEL, 8);
int_const!(c_DLGC_RADIOBUTTON, 64);
int_const!(c_DLGC_STATIC, 256);
int_const!(c_DLGC_UNDEFPUSHBUTTON, 32);
int_const!(c_DLGC_WANTALLKEYS, 4);
int_const!(c_DLGC_WANTARROWS, 1);
int_const!(c_DLGC_WANTCHARS, 128);
int_const!(c_DLGC_WANTMESSAGE, 4);
int_const!(c_DLGC_WANTTAB, 2);
int_const!(c_DM_GETDEFID, 1024);
int_const!(c_DM_REPOSITION, 1026);
int_const!(c_DM_SETDEFID, 1025);
int_const!(c_DS_3DLOOK, 4);
int_const!(c_DS_ABSALIGN, 1);
int_const!(c_DS_CENTER, 2048);
int_const!(c_DS_CENTERMOUSE, 4096);
int_const!(c_DS_CONTEXTHELP, 8192);
int_const!(c_DS_CONTROL, 1024);
int_const!(c_DS_FIXEDSYS, 8);
int_const!(c_DS_LOCALEDIT, 32);
int_const!(c_DS_MODALFRAME, 128);
int_const!(c_DS_NOFAILCREATE, 16);
int_const!(c_DS_NOIDLEMSG, 256);
int_const!(c_DS_SETFONT, 64);
int_const!(c_DS_SETFOREGROUND, 512);
int_const!(c_DS_SHELLFONT, 72);
int_const!(c_DS_SYSMODAL, 2);
int_const!(c_DS_USEPIXELS, 32768);
int_const!(c_DWLP_DLGPROC, 8);
int_const!(c_DWLP_MSGRESULT, 0);
int_const!(c_DWLP_USER, 16);
int_const!(c_EC_LEFTMARGIN, 1);
int_const!(c_EC_RIGHTMARGIN, 2);
int_const!(c_EC_USEFONTINFO, 65535);
int_const!(c_EIMES_CANCELCOMPSTRINFOCUS, 2);
int_const!(c_EIMES_COMPLETECOMPSTRKILLFOCUS, 4);
int_const!(c_EIMES_GETCOMPSTRATONCE, 1);
int_const!(c_EMSIS_COMPOSITIONSTRING, 1);
int_const!(c_EM_CANUNDO, 198);
int_const!(c_EM_CHARFROMPOS, 215);
int_const!(c_EM_EMPTYUNDOBUFFER, 205);
int_const!(c_EM_FMTLINES, 200);
int_const!(c_EM_GETFIRSTVISIBLELINE, 206);
int_const!(c_EM_GETHANDLE, 189);
int_const!(c_EM_GETIMESTATUS, 217);
int_const!(c_EM_GETLIMITTEXT, 213);
int_const!(c_EM_GETLINE, 196);
int_const!(c_EM_GETLINECOUNT, 186);
int_const!(c_EM_GETMARGINS, 212);
int_const!(c_EM_GETMODIFY, 184);
int_const!(c_EM_GETPASSWORDCHAR, 210);
int_const!(c_EM_GETRECT, 178);
int_const!(c_EM_GETSEL, 176);
int_const!(c_EM_GETTHUMB, 190);
int_const!(c_EM_GETWORDBREAKPROC, 209);
int_const!(c_EM_LIMITTEXT, 197);
int_const!(c_EM_LINEFROMCHAR, 201);
int_const!(c_EM_LINEINDEX, 187);
int_const!(c_EM_LINELENGTH, 193);
int_const!(c_EM_LINESCROLL, 182);
int_const!(c_EM_POSFROMCHAR, 214);
int_const!(c_EM_REPLACESEL, 194);
int_const!(c_EM_SCROLL, 181);
int_const!(c_EM_SCROLLCARET, 183);
int_const!(c_EM_SETHANDLE, 188);
int_const!(c_EM_SETIMESTATUS, 216);
int_const!(c_EM_SETLIMITTEXT, 197);
int_const!(c_EM_SETMARGINS, 211);
int_const!(c_EM_SETMODIFY, 185);
int_const!(c_EM_SETPASSWORDCHAR, 204);
int_const!(c_EM_SETREADONLY, 207);
int_const!(c_EM_SETRECT, 179);
int_const!(c_EM_SETRECTNP, 180);
int_const!(c_EM_SETSEL, 177);
int_const!(c_EM_SETTABSTOPS, 203);
int_const!(c_EM_SETWORDBREAKPROC, 208);
int_const!(c_EM_UNDO, 199);
int_const!(c_EN_ALIGN_LTR_EC, 1792);
int_const!(c_EN_ALIGN_RTL_EC, 1793);
int_const!(c_EN_CHANGE, 768);
int_const!(c_EN_ERRSPACE, 1280);
int_const!(c_EN_HSCROLL, 1537);
int_const!(c_EN_KILLFOCUS, 512);
int_const!(c_EN_MAXTEXT, 1281);
int_const!(c_EN_SETFOCUS, 256);
int_const!(c_EN_UPDATE, 1024);
int_const!(c_EN_VSCROLL, 1538);
int_const!(c_ES_AUTOHSCROLL, 128);
int_const!(c_ES_AUTOVSCROLL, 64);
int_const!(c_ES_CENTER, 1);
int_const!(c_ES_LEFT, 0);
int_const!(c_ES_LOWERCASE, 16);
int_const!(c_ES_MULTILINE, 4);
int_const!(c_ES_NOHIDESEL, 256);
int_const!(c_ES_NUMBER, 8192);
int_const!(c_ES_OEMCONVERT, 1024);
int_const!(c_ES_PASSWORD, 32);
int_const!(c_ES_READONLY, 2048);
int_const!(c_ES_RIGHT, 2);
int_const!(c_ES_UPPERCASE, 8);
int_const!(c_ES_WANTRETURN, 4096);
int_const!(c_FW_BOLD, 700);
int_const!(c_FW_DONTCARE, 0);
int_const!(c_FW_EXTRABOLD, 800);
int_const!(c_FW_EXTRALIGHT, 200);
int_const!(c_FW_HEAVY, 900);
int_const!(c_FW_LIGHT, 300);
int_const!(c_FW_MEDIUM, 500);
int_const!(c_FW_NORMAL, 400);
int_const!(c_FW_SEMIBOLD, 600);
int_const!(c_FW_THIN, 100);
int_const!(c_GWLP_HINSTANCE, -6);
int_const!(c_GWLP_HWNDPARENT, -8);
int_const!(c_GWLP_USERDATA, -21);
int_const!(c_GWLP_WNDPROC, -4);
int_const!(c_GWL_EXSTYLE, -20);
int_const!(c_GWL_ID, -12);
int_const!(c_GWL_STYLE, -16);
int_const!(c_HOLLOW_BRUSH, 5);
int_const!(c_ICC_ANIMATE_CLASS, 128);
int_const!(c_ICC_BAR_CLASSES, 4);
int_const!(c_ICC_COOL_CLASSES, 1024);
int_const!(c_ICC_DATE_CLASSES, 256);
int_const!(c_ICC_HOTKEY_CLASS, 64);
int_const!(c_ICC_INTERNET_CLASSES, 2048);
int_const!(c_ICC_LINK_CLASS, 32768);
int_const!(c_ICC_LISTVIEW_CLASSES, 1);
int_const!(c_ICC_NATIVEFNTCTL_CLASS, 8192);
int_const!(c_ICC_PAGESCROLLER_CLASS, 4096);
int_const!(c_ICC_PROGRESS_CLASS, 32);
int_const!(c_ICC_STANDARD_CLASSES, 16384);
int_const!(c_ICC_TAB_CLASSES, 8);
int_const!(c_ICC_TREEVIEW_CLASSES, 2);
int_const!(c_ICC_UPDOWN_CLASS, 16);
int_const!(c_ICC_USEREX_CLASSES, 512);
int_const!(c_ICC_WIN95_CLASSES, 255);
int_const!(c_IDABORT, 3);
int_const!(c_IDCANCEL, 2);
int_const!(c_IDCLOSE, 8);
int_const!(c_IDCONTINUE, 11);
int_const!(c_IDHELP, 9);
int_const!(c_IDIGNORE, 5);
int_const!(c_IDNO, 7);
int_const!(c_IDOK, 1);
int_const!(c_IDRETRY, 4);
int_const!(c_IDTIMEOUT, 32000);
int_const!(c_IDTRYAGAIN, 10);
int_const!(c_IDYES, 6);
int_const!(c_ID_PSREBOOTSYSTEM, 3);
int_const!(c_ID_PSRESTARTWINDOWS, 2);
int_const!(c_LBN_DBLCLK, 2);
int_const!(c_LBN_ERRSPACE, -2);
int_const!(c_LBN_KILLFOCUS, 5);
int_const!(c_LBN_SELCANCEL, 3);
int_const!(c_LBN_SELCHANGE, 1);
int_const!(c_LBN_SETFOCUS, 4);
int_const!(c_LBS_COMBOBOX, 32768);
int_const!(c_LBS_DISABLENOSCROLL, 4096);
int_const!(c_LBS_EXTENDEDSEL, 2048);
int_const!(c_LBS_HASSTRINGS, 64);
int_const!(c_LBS_MULTICOLUMN, 512);
int_const!(c_LBS_MULTIPLESEL, 8);
int_const!(c_LBS_NODATA, 8192);
int_const!(c_LBS_NOINTEGRALHEIGHT, 256);
int_const!(c_LBS_NOREDRAW, 4);
int_const!(c_LBS_NOSEL, 16384);
int_const!(c_LBS_NOTIFY, 1);
int_const!(c_LBS_OWNERDRAWFIXED, 16);
int_const!(c_LBS_OWNERDRAWVARIABLE, 32);
int_const!(c_LBS_SORT, 2);
int_const!(c_LBS_STANDARD, 10485763);
int_const!(c_LBS_USETABSTOPS, 128);
int_const!(c_LBS_WANTKEYBOARDINPUT, 1024);
int_const!(c_LB_ADDFILE, 406);
int_const!(c_LB_ADDSTRING, 384);
int_const!(c_LB_CTLCODE, 0);
int_const!(c_LB_DELETESTRING, 386);
int_const!(c_LB_DIR, 397);
int_const!(c_LB_ERR, -1);
int_const!(c_LB_ERRSPACE, -2);
int_const!(c_LB_FINDSTRING, 399);
int_const!(c_LB_FINDSTRINGEXACT, 418);
int_const!(c_LB_GETANCHORINDEX, 413);
int_const!(c_LB_GETCARETINDEX, 415);
int_const!(c_LB_GETCOUNT, 395);
int_const!(c_LB_GETCURSEL, 392);
int_const!(c_LB_GETHORIZONTALEXTENT, 403);
int_const!(c_LB_GETITEMDATA, 409);
int_const!(c_LB_GETITEMHEIGHT, 417);
int_const!(c_LB_GETITEMRECT, 408);
int_const!(c_LB_GETLISTBOXINFO, 434);
int_const!(c_LB_GETLOCALE, 422);
int_const!(c_LB_GETSEL, 391);
int_const!(c_LB_GETSELCOUNT, 400);
int_const!(c_LB_GETSELITEMS, 401);
int_const!(c_LB_GETTEXT, 393);
int_const!(c_LB_GETTEXTLEN, 394);
int_const!(c_LB_GETTOPINDEX, 398);
int_const!(c_LB_INITSTORAGE, 424);
int_const!(c_LB_INSERTSTRING, 385);
int_const!(c_LB_ITEMFROMPOINT, 425);
int_const!(c_LB_MSGMAX, 435);
int_const!(c_LB_MULTIPLEADDSTRING, 433);
int_const!(c_LB_OKAY, 0);
int_const!(c_LB_RESETCONTENT, 388);
int_const!(c_LB_SELECTSTRING, 396);
int_const!(c_LB_SELITEMRANGE, 411);
int_const!(c_LB_SELITEMRANGEEX, 387);
int_const!(c_LB_SETANCHORINDEX, 412);
int_const!(c_LB_SETCARETINDEX, 414);
int_const!(c_LB_SETCOLUMNWIDTH, 405);
int_const!(c_LB_SETCOUNT, 423);
int_const!(c_LB_SETCURSEL, 390);
int_const!(c_LB_SETHORIZONTALEXTENT, 404);
int_const!(c_LB_SETITEMDATA, 410);
int_const!(c_LB_SETITEMHEIGHT, 416);
int_const!(c_LB_SETLOCALE, 421);
int_const!(c_LB_SETSEL, 389);
int_const!(c_LB_SETTABSTOPS, 402);
int_const!(c_LB_SETTOPINDEX, 407);
int_const!(c_LVM_APPROXIMATEVIEWRECT, 4160);
int_const!(c_LVM_ARRANGE, 4118);
int_const!(c_LVM_CANCELEDITLABEL, 4275);
int_const!(c_LVM_CREATEDRAGIMAGE, 4129);
int_const!(c_LVM_DELETEALLITEMS, 4105);
int_const!(c_LVM_DELETECOLUMN, 4124);
int_const!(c_LVM_DELETEITEM, 4104);
int_const!(c_LVM_EDITLABEL, 4119);
int_const!(c_LVM_EDITLABELA, 4119);
int_const!(c_LVM_EDITLABELW, 4214);
int_const!(c_LVM_ENABLEGROUPVIEW, 4253);
int_const!(c_LVM_ENSUREVISIBLE, 4115);
int_const!(c_LVM_FINDITEMA, 4109);
int_const!(c_LVM_FINDITEMW, 4179);
int_const!(c_LVM_FIRST, 4096);
int_const!(c_LVM_GETBKCOLOR, 4096);
int_const!(c_LVM_GETBKIMAGE, 4165);
int_const!(c_LVM_GETBKIMAGEA, 4165);
int_const!(c_LVM_GETBKIMAGEW, 4235);
int_const!(c_LVM_GETCALLBACKMASK, 4106);
int_const!(c_LVM_GETCOLUMNA, 4121);
int_const!(c_LVM_GETCOLUMNORDERARRAY, 4155);
int_const!(c_LVM_GETCOLUMNW, 4191);
int_const!(c_LVM_GETCOLUMNWIDTH, 4125);
int_const!(c_LVM_GETCOUNTPERPAGE, 4136);
int_const!(c_LVM_GETEDITCONTROL, 4120);
int_const!(c_LVM_GETEMPTYTEXT, 4300);
int_const!(c_LVM_GETEXTENDEDLISTVIEWSTYLE, 4151);
int_const!(c_LVM_GETFOCUSEDGROUP, 4189);
int_const!(c_LVM_GETFOOTERINFO, 4302);
int_const!(c_LVM_GETFOOTERITEM, 4304);
int_const!(c_LVM_GETFOOTERITEMRECT, 4303);
int_const!(c_LVM_GETFOOTERRECT, 4301);
int_const!(c_LVM_GETGROUPCOUNT, 4248);
int_const!(c_LVM_GETGROUPINFO, 4245);
int_const!(c_LVM_GETGROUPINFOBYINDEX, 4249);
int_const!(c_LVM_GETGROUPMETRICS, 4252);
int_const!(c_LVM_GETGROUPRECT, 4194);
int_const!(c_LVM_GETGROUPSTATE, 4188);
int_const!(c_LVM_GETHEADER, 4127);
int_const!(c_LVM_GETHOTCURSOR, 4159);
int_const!(c_LVM_GETHOTITEM, 4157);
int_const!(c_LVM_GETHOVERTIME, 4168);
int_const!(c_LVM_GETIMAGELIST, 4098);
int_const!(c_LVM_GETINSERTMARK, 4263);
int_const!(c_LVM_GETINSERTMARKCOLOR, 4267);
int_const!(c_LVM_GETINSERTMARKRECT, 4265);
int_const!(c_LVM_GETISEARCHSTRING, 4148);
int_const!(c_LVM_GETISEARCHSTRINGA, 4148);
int_const!(c_LVM_GETISEARCHSTRINGW, 4213);
int_const!(c_LVM_GETITEM, 4101);
int_const!(c_LVM_GETITEMA, 4101);
int_const!(c_LVM_GETITEMCOUNT, 4100);
int_const!(c_LVM_GETITEMINDEXRECT, 4305);
int_const!(c_LVM_GETITEMPOSITION, 4112);
int_const!(c_LVM_GETITEMRECT, 4110);
int_const!(c_LVM_GETITEMSPACING, 4147);
int_const!(c_LVM_GETITEMSTATE, 4140);
int_const!(c_LVM_GETITEMTEXTA, 4141);
int_const!(c_LVM_GETITEMTEXTW, 4211);
int_const!(c_LVM_GETITEMW, 4171);
int_const!(c_LVM_GETNEXTITEM, 4108);
int_const!(c_LVM_GETNEXTITEMINDEX, 4307);
int_const!(c_LVM_GETNUMBEROFWORKAREAS, 4169);
int_const!(c_LVM_GETORIGIN, 4137);
int_const!(c_LVM_GETOUTLINECOLOR, 4272);
int_const!(c_LVM_GETSELECTEDCOLUMN, 4270);
int_const!(c_LVM_GETSELECTEDCOUNT, 4146);
int_const!(c_LVM_GETSELECTIONMARK, 4162);
int_const!(c_LVM_GETSTRINGWIDTHA, 4113);
int_const!(c_LVM_GETSTRINGWIDTHW, 4183);
int_const!(c_LVM_GETSUBITEMRECT, 4152);
int_const!(c_LVM_GETTEXTBKCOLOR, 4133);
int_const!(c_LVM_GETTEXTCOLOR, 4131);
int_const!(c_LVM_GETTILEINFO, 4261);
int_const!(c_LVM_GETTILEVIEWINFO, 4259);
int_const!(c_LVM_GETTOOLTIPS, 4174);
int_const!(c_LVM_GETTOPINDEX, 4135);
int_const!(c_LVM_GETUNICODEFORMAT, 8198);
int_const!(c_LVM_GETVIEW, 4239);
int_const!(c_LVM_GETVIEWRECT, 4130);
int_const!(c_LVM_GETWORKAREAS, 4166);
int_const!(c_LVM_HASGROUP, 4257);
int_const!(c_LVM_HITTEST, 4114);
int_const!(c_LVM_INSERTCOLUMNA, 4123);
int_const!(c_LVM_INSERTCOLUMNW, 4193);
int_const!(c_LVM_INSERTGROUP, 4241);
int_const!(c_LVM_INSERTGROUPSORTED, 4255);
int_const!(c_LVM_INSERTITEM, 4103);
int_const!(c_LVM_INSERTITEMA, 4103);
int_const!(c_LVM_INSERTITEMW, 4173);
int_const!(c_LVM_INSERTMARKHITTEST, 4264);
int_const!(c_LVM_ISGROUPVIEWENABLED, 4271);
int_const!(c_LVM_ISITEMVISIBLE, 4278);
int_const!(c_LVM_MAPIDTOINDEX, 4277);
int_const!(c_LVM_MAPINDEXTOID, 4276);
int_const!(c_LVM_MOVEGROUP, 4247);
int_const!(c_LVM_MOVEITEMTOGROUP, 4250);
int_const!(c_LVM_REDRAWITEMS, 4117);
int_const!(c_LVM_REMOVEALLGROUPS, 4256);
int_const!(c_LVM_REMOVEGROUP, 4246);
int_const!(c_LVM_SCROLL, 4116);
int_const!(c_LVM_SETBKCOLOR, 4097);
int_const!(c_LVM_SETBKIMAGE, 4164);
int_const!(c_LVM_SETBKIMAGEA, 4164);
int_const!(c_LVM_SETBKIMAGEW, 4234);
int_const!(c_LVM_SETCALLBACKMASK, 4107);
int_const!(c_LVM_SETCOLUMNA, 4122);
int_const!(c_LVM_SETCOLUMNORDERARRAY, 4154);
int_const!(c_LVM_SETCOLUMNW, 4192);
int_const!(c_LVM_SETCOLUMNWIDTH, 4126);
int_const!(c_LVM_SETEXTENDEDLISTVIEWSTYLE, 4150);
int_const!(c_LVM_SETGROUPINFO, 4243);
int_const!(c_LVM_SETGROUPMETRICS, 4251);
int_const!(c_LVM_SETHOTCURSOR, 4158);
int_const!(c_LVM_SETHOTITEM, 4156);
int_const!(c_LVM_SETHOVERTIME, 4167);
int_const!(c_LVM_SETICONSPACING, 4149);
int_const!(c_LVM_SETIMAGELIST, 4099);
int_const!(c_LVM_SETINSERTMARK, 4262);
int_const!(c_LVM_SETINSERTMARKCOLOR, 4266);
int_const!(c_LVM_SETITEM, 4102);
int_const!(c_LVM_SETITEMA, 4102);
int_const!(c_LVM_SETITEMCOUNT, 4143);
int_const!(c_LVM_SETITEMINDEXSTATE, 4306);
int_const!(c_LVM_SETITEMPOSITION, 4111);
int_const!(c_LVM_SETITEMPOSITION32, 4145);
int_const!(c_LVM_SETITEMSTATE, 4139);
int_const!(c_LVM_SETITEMTEXTA, 4142);
int_const!(c_LVM_SETITEMTEXTW, 4212);
int_const!(c_LVM_SETITEMW, 4172);
int_const!(c_LVM_SETOUTLINECOLOR, 4273);
int_const!(c_LVM_SETSELECTEDCOLUMN, 4236);
int_const!(c_LVM_SETSELECTIONMARK, 4163);
int_const!(c_LVM_SETTEXTBKCOLOR, 4134);
int_const!(c_LVM_SETTEXTCOLOR, 4132);
int_const!(c_LVM_SETTILEINFO, 4260);
int_const!(c_LVM_SETTILEVIEWINFO, 4258);
int_const!(c_LVM_SETTOOLTIPS, 4170);
int_const!(c_LVM_SETUNICODEFORMAT, 8197);
int_const!(c_LVM_SETVIEW, 4238);
int_const!(c_LVM_SETWORKAREAS, 4161);
int_const!(c_LVM_SORTGROUPS, 4254);
int_const!(c_LVM_SORTITEMS, 4144);
int_const!(c_LVM_SORTITEMSEX, 4177);
int_const!(c_LVM_SUBITEMHITTEST, 4153);
int_const!(c_LVM_UPDATE, 4138);
int_const!(c_LVNI_ABOVE, 256);
int_const!(c_LVNI_ALL, 0);
int_const!(c_LVNI_BELOW, 512);
int_const!(c_LVNI_CUT, 4);
int_const!(c_LVNI_DIRECTIONMASK, 3840);
int_const!(c_LVNI_DROPHILITED, 8);
int_const!(c_LVNI_FOCUSED, 1);
int_const!(c_LVNI_PREVIOUS, 32);
int_const!(c_LVNI_SAMEGROUPONLY, 128);
int_const!(c_LVNI_SELECTED, 2);
int_const!(c_LVNI_STATEMASK, 15);
int_const!(c_LVNI_TOLEFT, 1024);
int_const!(c_LVNI_TORIGHT, 2048);
int_const!(c_LVNI_VISIBLEONLY, 64);
int_const!(c_LVNI_VISIBLEORDER, 16);
int_const!(c_LVN_BEGINDRAG, 4294967187);
int_const!(c_LVN_BEGINLABELEDIT, 4294967191);
int_const!(c_LVN_BEGINLABELEDITA, 4294967191);
int_const!(c_LVN_BEGINLABELEDITW, 4294967121);
int_const!(c_LVN_BEGINRDRAG, 4294967185);
int_const!(c_LVN_BEGINSCROLL, 4294967116);
int_const!(c_LVN_COLUMNCLICK, 4294967188);
int_const!(c_LVN_COLUMNDROPDOWN, 4294967132);
int_const!(c_LVN_COLUMNOVERFLOWCLICK, 4294967130);
int_const!(c_LVN_DELETEALLITEMS, 4294967192);
int_const!(c_LVN_DELETEITEM, 4294967193);
int_const!(c_LVN_ENDLABELEDIT, 4294967190);
int_const!(c_LVN_ENDLABELEDITA, 4294967190);
int_const!(c_LVN_ENDLABELEDITW, 4294967120);
int_const!(c_LVN_ENDSCROLL, 4294967115);
int_const!(c_LVN_GETDISPINFO, 4294967146);
int_const!(c_LVN_GETDISPINFOA, 4294967146);
int_const!(c_LVN_GETDISPINFOW, 4294967119);
int_const!(c_LVN_GETEMPTYMARKUP, 4294967109);
int_const!(c_LVN_GETINFOTIP, 4294967139);
int_const!(c_LVN_GETINFOTIPA, 4294967139);
int_const!(c_LVN_GETINFOTIPW, 4294967138);
int_const!(c_LVN_HOTTRACK, 4294967175);
int_const!(c_LVN_INCREMENTALSEARCH, 4294967134);
int_const!(c_LVN_INCREMENTALSEARCHA, 4294967134);
int_const!(c_LVN_INCREMENTALSEARCHW, 4294967133);
int_const!(c_LVN_INSERTITEM, 4294967194);
int_const!(c_LVN_ITEMACTIVATE, 4294967182);
int_const!(c_LVN_ITEMCHANGED, 4294967195);
int_const!(c_LVN_ITEMCHANGING, 4294967196);
int_const!(c_LVN_KEYDOWN, 4294967141);
int_const!(c_LVN_LINKCLICK, 4294967112);
int_const!(c_LVN_MARQUEEBEGIN, 4294967140);
int_const!(c_LVN_ODCACHEHINT, 4294967183);
int_const!(c_LVN_ODFINDITEM, 4294967144);
int_const!(c_LVN_ODFINDITEMA, 4294967144);
int_const!(c_LVN_ODFINDITEMW, 4294967117);
int_const!(c_LVN_ODSTATECHANGED, 4294967181);
int_const!(c_LVN_SETDISPINFO, 4294967145);
int_const!(c_LVN_SETDISPINFOA, 4294967145);
int_const!(c_LVN_SETDISPINFOW, 4294967118);
int_const!(c_LVS_ALIGNLEFT, 2048);
int_const!(c_LVS_ALIGNMASK, 3072);
int_const!(c_LVS_ALIGNTOP, 0);
int_const!(c_LVS_AUTOARRANGE, 256);
int_const!(c_LVS_EDITLABELS, 512);
int_const!(c_LVS_EX_AUTOAUTOARRANGE, 16777216);
int_const!(c_LVS_EX_AUTOCHECKSELECT, 134217728);
int_const!(c_LVS_EX_AUTOSIZECOLUMNS, 268435456);
int_const!(c_LVS_EX_BORDERSELECT, 32768);
int_const!(c_LVS_EX_CHECKBOXES, 4);
int_const!(c_LVS_EX_COLUMNOVERFLOW, 2147483648);
int_const!(c_LVS_EX_COLUMNSNAPPOINTS, 1073741824);
int_const!(c_LVS_EX_DOUBLEBUFFER, 65536);
int_const!(c_LVS_EX_FLATSB, 256);
int_const!(c_LVS_EX_FULLROWSELECT, 32);
int_const!(c_LVS_EX_GRIDLINES, 1);
int_const!(c_LVS_EX_HEADERDRAGDROP, 16);
int_const!(c_LVS_EX_HEADERINALLVIEWS, 33554432);
int_const!(c_LVS_EX_HIDELABELS, 131072);
int_const!(c_LVS_EX_INFOTIP, 1024);
int_const!(c_LVS_EX_JUSTIFYCOLUMNS, 2097152);
int_const!(c_LVS_EX_LABELTIP, 16384);
int_const!(c_LVS_EX_MULTIWORKAREAS, 8192);
int_const!(c_LVS_EX_ONECLICKACTIVATE, 64);
int_const!(c_LVS_EX_REGIONAL, 512);
int_const!(c_LVS_EX_SIMPLESELECT, 1048576);
int_const!(c_LVS_EX_SINGLEROW, 262144);
int_const!(c_LVS_EX_SNAPTOGRID, 524288);
int_const!(c_LVS_EX_SUBITEMIMAGES, 2);
int_const!(c_LVS_EX_TRACKSELECT, 8);
int_const!(c_LVS_EX_TRANSPARENTBKGND, 4194304);
int_const!(c_LVS_EX_TRANSPARENTSHADOWTEXT, 8388608);
int_const!(c_LVS_EX_TWOCLICKACTIVATE, 128);
int_const!(c_LVS_EX_UNDERLINECOLD, 4096);
int_const!(c_LVS_EX_UNDERLINEHOT, 2048);
int_const!(c_LVS_ICON, 0);
int_const!(c_LVS_LIST, 3);
int_const!(c_LVS_NOCOLUMNHEADER, 16384);
int_const!(c_LVS_NOLABELWRAP, 128);
int_const!(c_LVS_NOSCROLL, 8192);
int_const!(c_LVS_NOSORTHEADER, 32768);
int_const!(c_LVS_OWNERDATA, 4096);
int_const!(c_LVS_OWNERDRAWFIXED, 1024);
int_const!(c_LVS_REPORT, 1);
int_const!(c_LVS_SHAREIMAGELISTS, 64);
int_const!(c_LVS_SHOWSELALWAYS, 8);
int_const!(c_LVS_SINGLESEL, 4);
int_const!(c_LVS_SMALLICON, 2);
int_const!(c_LVS_SORTASCENDING, 16);
int_const!(c_LVS_SORTDESCENDING, 32);
int_const!(c_LVS_TYPEMASK, 3);
int_const!(c_LVS_TYPESTYLEMASK, 64512);
int_const!(c_MB_ABORTRETRYIGNORE, 2);
int_const!(c_MB_APPLMODAL, 0);
int_const!(c_MB_CANCELTRYCONTINUE, 6);
int_const!(c_MB_DEFAULT_DESKTOP_ONLY, 131072);
int_const!(c_MB_DEFBUTTON1, 0);
int_const!(c_MB_DEFBUTTON2, 256);
int_const!(c_MB_DEFBUTTON3, 512);
int_const!(c_MB_DEFBUTTON4, 768);
int_const!(c_MB_HELP, 16384);
int_const!(c_MB_ICONASTERISK, 64);
int_const!(c_MB_ICONERROR, 16);
int_const!(c_MB_ICONEXCLAMATION, 48);
int_const!(c_MB_ICONHAND, 16);
int_const!(c_MB_ICONINFORMATION, 64);
int_const!(c_MB_ICONQUESTION, 32);
int_const!(c_MB_ICONSTOP, 16);
int_const!(c_MB_ICONWARNING, 48);
int_const!(c_MB_OK, 0);
int_const!(c_MB_OKCANCEL, 1);
int_const!(c_MB_OWNER_CENTER, 1073741824);
int_const!(c_MB_RETRYCANCEL, 5);
int_const!(c_MB_RIGHT, 524288);
int_const!(c_MB_RTLREADING, 1048576);
int_const!(c_MB_SERVICE_NOTIFICATION, 2097152);
int_const!(c_MB_SERVICE_NOTIFICATION_NT3X, 262144);
int_const!(c_MB_SETFOREGROUND, 65536);
int_const!(c_MB_SYSTEMMODAL, 4096);
int_const!(c_MB_TASKMODAL, 8192);
int_const!(c_MB_TOPMOST, 262144);
int_const!(c_MB_YESNO, 4);
int_const!(c_MB_YESNOCANCEL, 3);
int_const!(c_NULL_BRUSH, 5);
int_const!(c_ODA_DRAWENTIRE, 1);
int_const!(c_ODA_FOCUS, 4);
int_const!(c_ODA_SELECT, 2);
int_const!(c_ODS_CHECKED, 8);
int_const!(c_ODS_COMBOBOXEDIT, 4096);
int_const!(c_ODS_DEFAULT, 32);
int_const!(c_ODS_DISABLED, 4);
int_const!(c_ODS_FOCUS, 16);
int_const!(c_ODS_GRAYED, 2);
int_const!(c_ODS_SELECTED, 1);
int_const!(c_ODT_BUTTON, 4);
int_const!(c_ODT_COMBOBOX, 3);
int_const!(c_ODT_LISTBOX, 2);
int_const!(c_ODT_LISTVIEW, 102);
int_const!(c_ODT_MENU, 1);
int_const!(c_ODT_STATIC, 5);
int_const!(c_ODT_TAB, 101);
int_const!(c_PBM_DELTAPOS, 1027);
int_const!(c_PBM_GETBARCOLOR, 1039);
int_const!(c_PBM_GETBKCOLOR, 1038);
int_const!(c_PBM_GETPOS, 1032);
int_const!(c_PBM_GETRANGE, 1031);
int_const!(c_PBM_GETSTATE, 1041);
int_const!(c_PBM_GETSTEP, 1037);
int_const!(c_PBM_SETBARCOLOR, 1033);
int_const!(c_PBM_SETBKCOLOR, 8193);
int_const!(c_PBM_SETMARQUEE, 1034);
int_const!(c_PBM_SETPOS, 1026);
int_const!(c_PBM_SETRANGE, 1025);
int_const!(c_PBM_SETRANGE32, 1030);
int_const!(c_PBM_SETSTATE, 1040);
int_const!(c_PBM_SETSTEP, 1028);
int_const!(c_PBM_STEPIT, 1029);
int_const!(c_PBST_ERROR, 2);
int_const!(c_PBST_NORMAL, 1);
int_const!(c_PBST_PAUSED, 3);
int_const!(c_PBS_MARQUEE, 8);
int_const!(c_PBS_SMOOTH, 1);
int_const!(c_PBS_SMOOTHREVERSE, 16);
int_const!(c_PBS_VERTICAL, 4);
int_const!(c_PROP_LG_CXDLG, 252);
int_const!(c_PROP_LG_CYDLG, 218);
int_const!(c_PROP_MED_CXDLG, 227);
int_const!(c_PROP_MED_CYDLG, 215);
int_const!(c_PROP_SM_CXDLG, 212);
int_const!(c_PROP_SM_CYDLG, 188);
int_const!(c_PSBTN_APPLYNOW, 4);
int_const!(c_PSBTN_BACK, 0);
int_const!(c_PSBTN_CANCEL, 5);
int_const!(c_PSBTN_FINISH, 2);
int_const!(c_PSBTN_HELP, 6);
int_const!(c_PSBTN_MAX, 6);
int_const!(c_PSBTN_NEXT, 1);
int_const!(c_PSBTN_OK, 3);
int_const!(c_PSM_ADDPAGE, 1127);
int_const!(c_PSM_APPLY, 1134);
int_const!(c_PSM_CANCELTOCLOSE, 1131);
int_const!(c_PSM_CHANGED, 1128);
int_const!(c_PSM_ENABLEWIZBUTTONS, 1163);
int_const!(c_PSM_GETCURRENTPAGEHWND, 1142);
int_const!(c_PSM_GETRESULT, 1159);
int_const!(c_PSM_GETTABCONTROL, 1140);
int_const!(c_PSM_HWNDTOINDEX, 1153);
int_const!(c_PSM_IDTOINDEX, 1157);
int_const!(c_PSM_INDEXTOHWND, 1154);
int_const!(c_PSM_INDEXTOID, 1158);
int_const!(c_PSM_INDEXTOPAGE, 1156);
int_const!(c_PSM_INSERTPAGE, 1143);
int_const!(c_PSM_ISDIALOGMESSAGE, 1141);
int_const!(c_PSM_PAGETOINDEX, 1155);
int_const!(c_PSM_PRESSBUTTON, 1137);
int_const!(c_PSM_QUERYSIBLINGS, 1132);
int_const!(c_PSM_REBOOTSYSTEM, 1130);
int_const!(c_PSM_RECALCPAGESIZES, 1160);
int_const!(c_PSM_REMOVEPAGE, 1126);
int_const!(c_PSM_RESTARTWINDOWS, 1129);
int_const!(c_PSM_SETBUTTONTEXT, 1164);
int_const!(c_PSM_SETCURSEL, 1125);
int_const!(c_PSM_SETCURSELID, 1138);
int_const!(c_PSM_SETFINISHTEXT, 1139);
int_const!(c_PSM_SETHEADERSUBTITLE, 1151);
int_const!(c_PSM_SETHEADERTITLE, 1149);
int_const!(c_PSM_SETNEXTTEXT, 1161);
int_const!(c_PSM_SETTITLE, 1135);
int_const!(c_PSM_SETWIZBUTTONS, 1136);
int_const!(c_PSM_SHOWWIZBUTTONS, 1162);
int_const!(c_PSM_UNCHANGED, 1133);
int_const!(c_PSNRET_INVALID, 1);
int_const!(c_PSNRET_INVALID_NOCHANGEPAGE, 2);
int_const!(c_PSNRET_MESSAGEHANDLED, 3);
int_const!(c_PSNRET_NOERROR, 0);
int_const!(c_PSN_APPLY, 4294967094);
int_const!(c_PSN_GETOBJECT, 4294967086);
int_const!(c_PSN_HELP, 4294967091);
int_const!(c_PSN_KILLACTIVE, 4294967095);
int_const!(c_PSN_QUERYCANCEL, 4294967087);
int_const!(c_PSN_QUERYINITIALFOCUS, 4294967083);
int_const!(c_PSN_RESET, 4294967093);
int_const!(c_PSN_SETACTIVE, 4294967096);
int_const!(c_PSN_TRANSLATEACCELERATOR, 4294967084);
int_const!(c_PSN_WIZBACK, 4294967090);
int_const!(c_PSN_WIZFINISH, 4294967088);
int_const!(c_PSN_WIZNEXT, 4294967089);
int_const!(c_PSWIZBF_ELEVATIONREQUIRED, 1);
int_const!(c_PSWIZB_BACK, 1);
int_const!(c_PSWIZB_CANCEL, 16);
int_const!(c_PSWIZB_DISABLEDFINISH, 8);
int_const!(c_PSWIZB_FINISH, 4);
int_const!(c_PSWIZB_NEXT, 2);
int_const!(c_PSWIZB_RESTORE, 1);
int_const!(c_PSWIZB_SHOW, 0);
int_const!(c_PSWIZF_SETCOLOR, 4294967295);
int_const!(c_SBM_ENABLE_ARROWS, 228);
int_const!(c_SBM_GETPOS, 225);
int_const!(c_SBM_GETRANGE, 227);
int_const!(c_SBM_GETSCROLLBARINFO, 235);
int_const!(c_SBM_GETSCROLLINFO, 234);
int_const!(c_SBM_SETPOS, 224);
int_const!(c_SBM_SETRANGE, 226);
int_const!(c_SBM_SETRANGEREDRAW, 230);
int_const!(c_SBM_SETSCROLLINFO, 233);
int_const!(c_SBS_BOTTOMALIGN, 4);
int_const!(c_SBS_HORZ, 0);
int_const!(c_SBS_LEFTALIGN, 2);
int_const!(c_SBS_RIGHTALIGN, 4);
int_const!(c_SBS_SIZEBOX, 8);
int_const!(c_SBS_SIZEBOXBOTTOMRIGHTALIGN, 4);
int_const!(c_SBS_SIZEBOXTOPLEFTALIGN, 2);
int_const!(c_SBS_SIZEGRIP, 16);
int_const!(c_SBS_TOPALIGN, 2);
int_const!(c_SBS_VERT, 1);
int_const!(c_SB_BOTTOM, 7);
int_const!(c_SB_ENDSCROLL, 8);
int_const!(c_SB_LEFT, 6);
int_const!(c_SB_LINEDOWN, 1);
int_const!(c_SB_LINELEFT, 0);
int_const!(c_SB_LINERIGHT, 1);
int_const!(c_SB_LINEUP, 0);
int_const!(c_SB_PAGEDOWN, 3);
int_const!(c_SB_PAGELEFT, 2);
int_const!(c_SB_PAGERIGHT, 3);
int_const!(c_SB_PAGEUP, 2);
int_const!(c_SB_RIGHT, 7);
int_const!(c_SB_THUMBPOSITION, 4);
int_const!(c_SB_THUMBTRACK, 5);
int_const!(c_SB_TOP, 6);
int_const!(c_SIF_ALL, 23);
int_const!(c_SIF_DISABLENOSCROLL, 8);
int_const!(c_SIF_PAGE, 2);
int_const!(c_SIF_POS, 4);
int_const!(c_SIF_RANGE, 1);
int_const!(c_SIF_TRACKPOS, 16);
int_const!(c_SS_BITMAP, 14);
int_const!(c_SS_BLACKFRAME, 7);
int_const!(c_SS_BLACKRECT, 4);
int_const!(c_SS_CENTER, 1);
int_const!(c_SS_CENTERIMAGE, 512);
int_const!(c_SS_EDITCONTROL, 8192);
int_const!(c_SS_ELLIPSISMASK, 49152);
int_const!(c_SS_ENDELLIPSIS, 16384);
int_const!(c_SS_ENHMETAFILE, 15);
int_const!(c_SS_ETCHEDFRAME, 18);
int_const!(c_SS_ETCHEDHORZ, 16);
int_const!(c_SS_ETCHEDVERT, 17);
int_const!(c_SS_GRAYFRAME, 8);
int_const!(c_SS_GRAYRECT, 5);
int_const!(c_SS_ICON, 3);
int_const!(c_SS_LEFT, 0);
int_const!(c_SS_LEFTNOWORDWRAP, 12);
int_const!(c_SS_NOPREFIX, 128);
int_const!(c_SS_NOTIFY, 256);
int_const!(c_SS_OWNERDRAW, 13);
int_const!(c_SS_PATHELLIPSIS, 32768);
int_const!(c_SS_REALSIZECONTROL, 64);
int_const!(c_SS_REALSIZEIMAGE, 2048);
int_const!(c_SS_RIGHT, 2);
int_const!(c_SS_RIGHTJUST, 1024);
int_const!(c_SS_SIMPLE, 11);
int_const!(c_SS_SUNKEN, 4096);
int_const!(c_SS_TYPEMASK, 31);
int_const!(c_SS_USERITEM, 10);
int_const!(c_SS_WHITEFRAME, 9);
int_const!(c_SS_WHITERECT, 6);
int_const!(c_SS_WORDELLIPSIS, 49152);
int_const!(c_STM_GETICON, 369);
int_const!(c_STM_GETIMAGE, 371);
int_const!(c_STM_MSGMAX, 372);
int_const!(c_STM_SETICON, 368);
int_const!(c_STM_SETIMAGE, 370);
int_const!(c_STN_CLICKED, 0);
int_const!(c_STN_DBLCLK, 1);
int_const!(c_STN_DISABLE, 3);
int_const!(c_STN_ENABLE, 2);
int_const!(c_SW_FORCEMINIMIZE, 11);
int_const!(c_SW_HIDE, 0);
int_const!(c_SW_MAXIMIZE, 3);
int_const!(c_SW_MINIMIZE, 6);
int_const!(c_SW_NORMAL, 1);
int_const!(c_SW_RESTORE, 9);
int_const!(c_SW_SHOW, 5);
int_const!(c_SW_SHOWDEFAULT, 10);
int_const!(c_SW_SHOWMAXIMIZED, 3);
int_const!(c_SW_SHOWMINIMIZED, 2);
int_const!(c_SW_SHOWMINNOACTIVE, 7);
int_const!(c_SW_SHOWNA, 8);
int_const!(c_SW_SHOWNOACTIVATE, 4);
int_const!(c_SW_SHOWNORMAL, 1);
int_const!(c_TBCD_CHANNEL, 3);
int_const!(c_TBCD_THUMB, 2);
int_const!(c_TBCD_TICS, 1);
int_const!(c_TBM_CLEARSEL, 1043);
int_const!(c_TBM_CLEARTICS, 1033);
int_const!(c_TBM_GETBUDDY, 1057);
int_const!(c_TBM_GETCHANNELRECT, 1050);
int_const!(c_TBM_GETLINESIZE, 1048);
int_const!(c_TBM_GETNUMTICS, 1040);
int_const!(c_TBM_GETPAGESIZE, 1046);
int_const!(c_TBM_GETPOS, 1024);
int_const!(c_TBM_GETPTICS, 1038);
int_const!(c_TBM_GETRANGEMAX, 1026);
int_const!(c_TBM_GETRANGEMIN, 1025);
int_const!(c_TBM_GETSELEND, 1042);
int_const!(c_TBM_GETSELSTART, 1041);
int_const!(c_TBM_GETTHUMBLENGTH, 1052);
int_const!(c_TBM_GETTHUMBRECT, 1049);
int_const!(c_TBM_GETTIC, 1027);
int_const!(c_TBM_GETTICPOS, 1039);
int_const!(c_TBM_GETTOOLTIPS, 1054);
int_const!(c_TBM_GETUNICODEFORMAT, 8198);
int_const!(c_TBM_SETBUDDY, 1056);
int_const!(c_TBM_SETLINESIZE, 1047);
int_const!(c_TBM_SETPAGESIZE, 1045);
int_const!(c_TBM_SETPOS, 1029);
int_const!(c_TBM_SETRANGE, 1030);
int_const!(c_TBM_SETRANGEMAX, 1032);
int_const!(c_TBM_SETRANGEMIN, 1031);
int_const!(c_TBM_SETSEL, 1034);
int_const!(c_TBM_SETSELEND, 1036);
int_const!(c_TBM_SETSELSTART, 1035);
int_const!(c_TBM_SETTHUMBLENGTH, 1051);
int_const!(c_TBM_SETTIC, 1028);
int_const!(c_TBM_SETTICFREQ, 1044);
int_const!(c_TBM_SETTIPSIDE, 1055);
int_const!(c_TBM_SETTOOLTIPS, 1053);
int_const!(c_TBM_SETUNICODEFORMAT, 8197);
int_const!(c_TBS_AUTOTICKS, 1);
int_const!(c_TBS_BOTH, 8);
int_const!(c_TBS_BOTTOM, 0);
int_const!(c_TBS_DOWNISLEFT, 1024);
int_const!(c_TBS_ENABLESELRANGE, 32);
int_const!(c_TBS_FIXEDLENGTH, 64);
int_const!(c_TBS_HORZ, 0);
int_const!(c_TBS_LEFT, 4);
int_const!(c_TBS_NOTHUMB, 128);
int_const!(c_TBS_NOTICKS, 16);
int_const!(c_TBS_NOTIFYBEFOREMOVE, 2048);
int_const!(c_TBS_REVERSED, 512);
int_const!(c_TBS_RIGHT, 0);
int_const!(c_TBS_TOOLTIPS, 256);
int_const!(c_TBS_TOP, 4);
int_const!(c_TBS_TRANSPARENTBKGND, 4096);
int_const!(c_TBS_VERT, 2);
int_const!(c_TBTS_BOTTOM, 2);
int_const!(c_TBTS_LEFT, 1);
int_const!(c_TBTS_RIGHT, 3);
int_const!(c_TBTS_TOP, 0);
int_const!(c_TB_BOTTOM, 7);
int_const!(c_TB_ENDTRACK, 8);
int_const!(c_TB_LINEDOWN, 1);
int_const!(c_TB_LINEUP, 0);
int_const!(c_TB_PAGEDOWN, 3);
int_const!(c_TB_PAGEUP, 2);
int_const!(c_TB_THUMBPOSITION, 4);
int_const!(c_TB_THUMBTRACK, 5);
int_const!(c_TB_TOP, 6);
int_const!(c_TCHT_NOWHERE, 1);
int_const!(c_TCHT_ONITEM, 6);
int_const!(c_TCHT_ONITEMICON, 2);
int_const!(c_TCHT_ONITEMLABEL, 4);
int_const!(c_TCIF_IMAGE, 2);
int_const!(c_TCIF_PARAM, 8);
int_const!(c_TCIF_RTLREADING, 4);
int_const!(c_TCIF_STATE, 16);
int_const!(c_TCIF_TEXT, 1);
int_const!(c_TCIS_BUTTONPRESSED, 1);
int_const!(c_TCIS_HIGHLIGHTED, 2);
int_const!(c_TCM_ADJUSTRECT, 4904);
int_const!(c_TCM_DELETEALLITEMS, 4873);
int_const!(c_TCM_DELETEITEM, 4872);
int_const!(c_TCM_DESELECTALL, 4914);
int_const!(c_TCM_GETCURFOCUS, 4911);
int_const!(c_TCM_GETCURSEL, 4875);
int_const!(c_TCM_GETEXTENDEDSTYLE, 4917);
int_const!(c_TCM_GETIMAGELIST, 4866);
int_const!(c_TCM_GETITEMCOUNT, 4868);
int_const!(c_TCM_GETITEMRECT, 4874);
int_const!(c_TCM_GETROWCOUNT, 4908);
int_const!(c_TCM_GETTOOLTIPS, 4909);
int_const!(c_TCM_GETUNICODEFORMAT, 8198);
int_const!(c_TCM_HIGHLIGHTITEM, 4915);
int_const!(c_TCM_HITTEST, 4877);
int_const!(c_TCM_REMOVEIMAGE, 4906);
int_const!(c_TCM_SETCURFOCUS, 4912);
int_const!(c_TCM_SETCURSEL, 4876);
int_const!(c_TCM_SETEXTENDEDSTYLE, 4916);
int_const!(c_TCM_SETIMAGELIST, 4867);
int_const!(c_TCM_SETITEMEXTRA, 4878);
int_const!(c_TCM_SETITEMSIZE, 4905);
int_const!(c_TCM_SETMINTABWIDTH, 4913);
int_const!(c_TCM_SETPADDING, 4907);
int_const!(c_TCM_SETTOOLTIPS, 4910);
int_const!(c_TCM_SETUNICODEFORMAT, 8197);
int_const!(c_TCN_FOCUSCHANGE, 4294966742);
int_const!(c_TCN_GETOBJECT, 4294966743);
int_const!(c_TCN_KEYDOWN, 4294966746);
int_const!(c_TCN_SELCHANGE, 4294966745);
int_const!(c_TCN_SELCHANGING, 4294966744);
int_const!(c_TCS_BOTTOM, 2);
int_const!(c_TCS_BUTTONS, 256);
int_const!(c_TCS_EX_FLATSEPARATORS, 1);
int_const!(c_TCS_EX_REGISTERDROP, 2);
int_const!(c_TCS_FIXEDWIDTH, 1024);
int_const!(c_TCS_FLATBUTTONS, 8);
int_const!(c_TCS_FOCUSNEVER, 32768);
int_const!(c_TCS_FOCUSONBUTTONDOWN, 4096);
int_const!(c_TCS_FORCEICONLEFT, 16);
int_const!(c_TCS_FORCELABELLEFT, 32);
int_const!(c_TCS_HOTTRACK, 64);
int_const!(c_TCS_MULTILINE, 512);
int_const!(c_TCS_MULTISELECT, 4);
int_const!(c_TCS_OWNERDRAWFIXED, 8192);
int_const!(c_TCS_RAGGEDRIGHT, 2048);
int_const!(c_TCS_RIGHT, 2);
int_const!(c_TCS_RIGHTJUSTIFY, 0);
int_const!(c_TCS_SCROLLOPPOSITE, 1);
int_const!(c_TCS_SINGLELINE, 0);
int_const!(c_TCS_TABS, 0);
int_const!(c_TCS_TOOLTIPS, 16384);
int_const!(c_TCS_VERTICAL, 128);
int_const!(c_TRBN_THUMBPOSCHANGING, 4294965794);
int_const!(c_WB_ISDELIMITER, 2);
int_const!(c_WB_LEFT, 0);
int_const!(c_WB_RIGHT, 1);
int_const!(c_WHITE_BRUSH, 0);
int_const!(c_WIZ_BODYCX, 184);
int_const!(c_WIZ_BODYX, 92);
int_const!(c_WIZ_CXBMP, 80);
int_const!(c_WIZ_CXDLG, 276);
int_const!(c_WIZ_CYDLG, 140);
int_const!(c_WS_BORDER, 8388608);
int_const!(c_WS_CAPTION, 12582912);
int_const!(c_WS_CHILD, 1073741824);
int_const!(c_WS_CHILDWINDOW, 1073741824);
int_const!(c_WS_CLIPCHILDREN, 33554432);
int_const!(c_WS_CLIPSIBLINGS, 67108864);
int_const!(c_WS_DISABLED, 134217728);
int_const!(c_WS_DLGFRAME, 4194304);
int_const!(c_WS_EX_ACCEPTFILES, 16);
int_const!(c_WS_EX_APPWINDOW, 262144);
int_const!(c_WS_EX_CLIENTEDGE, 512);
int_const!(c_WS_EX_COMPOSITED, 33554432);
int_const!(c_WS_EX_CONTEXTHELP, 1024);
int_const!(c_WS_EX_CONTROLPARENT, 65536);
int_const!(c_WS_EX_DLGMODALFRAME, 1);
int_const!(c_WS_EX_LAYERED, 524288);
int_const!(c_WS_EX_LAYOUTRTL, 4194304);
int_const!(c_WS_EX_LEFT, 0);
int_const!(c_WS_EX_LEFTSCROLLBAR, 16384);
int_const!(c_WS_EX_LTRREADING, 0);
int_const!(c_WS_EX_MDICHILD, 64);
int_const!(c_WS_EX_NOACTIVATE, 134217728);
int_const!(c_WS_EX_NOINHERITLAYOUT, 1048576);
int_const!(c_WS_EX_NOPARENTNOTIFY, 4);
int_const!(c_WS_EX_OVERLAPPEDWINDOW, 768);
int_const!(c_WS_EX_PALETTEWINDOW, 392);
int_const!(c_WS_EX_RIGHT, 4096);
int_const!(c_WS_EX_RIGHTSCROLLBAR, 0);
int_const!(c_WS_EX_RTLREADING, 8192);
int_const!(c_WS_EX_STATICEDGE, 131072);
int_const!(c_WS_EX_TOOLWINDOW, 128);
int_const!(c_WS_EX_TOPMOST, 8);
int_const!(c_WS_EX_TRANSPARENT, 32);
int_const!(c_WS_EX_WINDOWEDGE, 256);
int_const!(c_WS_GROUP, 131072);
int_const!(c_WS_HSCROLL, 1048576);
int_const!(c_WS_ICONIC, 536870912);
int_const!(c_WS_MAXIMIZE, 16777216);
int_const!(c_WS_MAXIMIZEBOX, 65536);
int_const!(c_WS_MINIMIZE, 536870912);
int_const!(c_WS_MINIMIZEBOX, 131072);
int_const!(c_WS_OVERLAPPED, 0);
int_const!(c_WS_OVERLAPPEDWINDOW, 13565952);
int_const!(c_WS_POPUP, 2147483648);
int_const!(c_WS_POPUPWINDOW, 2156396544);
int_const!(c_WS_SIZEBOX, 262144);
int_const!(c_WS_SYSMENU, 524288);
int_const!(c_WS_TABSTOP, 65536);
int_const!(c_WS_THICKFRAME, 262144);
int_const!(c_WS_TILED, 0);
int_const!(c_WS_TILEDWINDOW, 13565952);
int_const!(c_WS_VISIBLE, 268435456);
int_const!(c_WS_VSCROLL, 2097152);
str_const!(c_HEADER, "SysHeader32");
str_const!(c_LINK, "SysLink");
str_const!(c_LISTVIEW, "SysListView32");
str_const!(c_TREEVIEW, "SysTreeView32");
str_const!(c_TABCONTROL, "SysTabControl32");
str_const!(c_IPADDRESS, "SysIPAddress32");
str_const!(c_PAGESCROLLER, "SysPager");
str_const!(c_ANIMATE, "SysAnimate32");
str_const!(c_MONTHCAL, "SysMonthCal32");
str_const!(c_DATETIMEPICK, "SysDateTimePick32");
str_const!(c_COMBOBOXEX, "ComboBoxEx32");
str_const!(c_NATIVEFONTCTL, "NativeFontCtl");
str_const!(c_TOOLBAR, "ToolbarWindow32");
str_const!(c_REBAR, "ReBarWindow32");
str_const!(c_TOOLTIPS, "tooltips_class32");
str_const!(c_STATUS, "msctls_statusbar32");
str_const!(c_TRACKBAR, "msctls_trackbar32");
str_const!(c_UPDOWN, "msctls_updown32");
str_const!(c_PROGRESS, "msctls_progress32");
str_const!(c_HOTKEY, "msctls_hotkey32");

// ---------------------------------------------------------------------------
// Internal Win32 message constants used by the form semantics
// ---------------------------------------------------------------------------

const WM_INITDIALOG: i64 = 0x0110;

const MB_OK: i64 = 0x0000;
const MB_OKCANCEL: i64 = 0x0001;
const MB_ABORTRETRYIGNORE: i64 = 0x0002;
const MB_YESNOCANCEL: i64 = 0x0003;
const MB_YESNO: i64 = 0x0004;
const MB_RETRYCANCEL: i64 = 0x0005;
const MB_CANCELTRYCONTINUE: i64 = 0x0006;
const MB_TYPEMASK: i64 = 0x000F;
const IDOK: i64 = 1;
const IDCANCEL: i64 = 2;
const IDABORT: i64 = 3;
const IDRETRY: i64 = 4;
const IDIGNORE: i64 = 5;
const IDYES: i64 = 6;
const IDNO: i64 = 7;
const IDTRYAGAIN: i64 = 10;
const IDCONTINUE: i64 = 11;

const BM_GETCHECK: i64 = 0x00F0;
const BM_SETCHECK: i64 = 0x00F1;
const BM_GETSTATE: i64 = 0x00F2;
const BM_SETSTATE: i64 = 0x00F3;
const BM_SETSTYLE: i64 = 0x00F4;
const BM_CLICK: i64 = 0x00F5;
const CB_ADDSTRING: i64 = 0x0143;
const CB_INSERTSTRING: i64 = 0x014A;
const CB_GETCOUNT: i64 = 0x0146;
const CB_GETCURSEL: i64 = 0x0147;
const CB_SETCURSEL: i64 = 0x014E;
const CB_RESETCONTENT: i64 = 0x014B;
const LB_ADDSTRING: i64 = 0x0180;
const LB_INSERTSTRING: i64 = 0x0181;
const LB_GETCOUNT: i64 = 0x018B;
const LB_GETCURSEL: i64 = 0x0188;
const LB_SETCURSEL: i64 = 0x0186;
const LB_GETSEL: i64 = 0x00C7;
const LB_RESETCONTENT: i64 = 0x0184;
const SBM_SETPOS: i64 = 0x00E0;
const SBM_GETPOS: i64 = 0x00E1;

const WND_BUTTON: i64 = 0x0080;
const WND_EDIT: i64 = 0x0081;
const WND_STATIC: i64 = 0x0082;
const WND_LISTBOX: i64 = 0x0083;
const WND_SCROLLBAR: i64 = 0x0084;
const WND_COMBOBOX: i64 = 0x0085;

const BS_TYPEMASK: u32 = 0x0000000F;
const BS_PUSHBUTTON: i64 = 0;
const BS_DEFPUSHBUTTON: i64 = 1;
const BS_CHECKBOX: i64 = 2;
const BS_AUTOCHECKBOX: i64 = 3;
const BS_RADIOBUTTON: i64 = 4;
const BS_GROUPBOX: i64 = 7;
const BS_AUTORADIOBUTTON: i64 = 9;
const ES_READONLY: u32 = 0x0800;
const CBS_DROPDOWNLIST: u32 = 0x0003;
const CBS_TYPEMASK: u32 = 0x0003;

// ---------------------------------------------------------------------------
// Platform prompt helpers
// ---------------------------------------------------------------------------

fn headless_dialogs() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let flag = |name: &str| {
            std::env::var(name).ok().map(|v| {
                let s = v.trim().to_ascii_lowercase();
                !(s.is_empty() || s == "0" || s == "false" || s == "no")
            })
        };
        if let Some(v) = flag("KRKR_RS_OFFSCREEN") {
            return v;
        }
        flag("KRKR_RS_AUTOTEST").unwrap_or(false)
            || std::env::var("KRKR_RS_AT_HARNESS")
                .map(|v| !v.is_empty())
                .unwrap_or(false)
    })
}

#[cfg(windows)]
mod win32_ui {
    use std::ffi::c_void;

    type Hwnd = isize;
    type Hinstance = isize;

    #[link(name = "user32")]
    extern "system" {
        fn DialogBoxIndirectParamW(
            hinstance: Hinstance,
            template: *const c_void,
            owner: Hwnd,
            proc_: Option<unsafe extern "system" fn(Hwnd, u32, usize, isize) -> isize>,
            lparam: isize,
        ) -> isize;
        fn EndDialog(hwnd: Hwnd, result: isize) -> i32;
        fn GetDlgItem(hwnd: Hwnd, id: i32) -> Hwnd;
        fn SetDlgItemTextW(hwnd: Hwnd, id: i32, text: *const u16) -> i32;
        fn GetWindowTextLengthW(hwnd: Hwnd) -> i32;
        fn GetWindowTextW(hwnd: Hwnd, buf: *mut u16, max: i32) -> i32;
        fn SetWindowLongPtrW(hwnd: Hwnd, index: i32, val: isize) -> isize;
        fn GetWindowLongPtrW(hwnd: Hwnd, index: i32) -> isize;
        fn SetFocus(hwnd: Hwnd) -> Hwnd;
        fn SendMessageW(hwnd: Hwnd, msg: u32, wp: usize, lp: isize) -> isize;
        fn GetStockObject(i: i32) -> isize;
    }

    const GWLP_USERDATA: i32 = -21;
    const WM_INITDIALOG: u32 = 0x0110;
    const WM_COMMAND: u32 = 0x0111;
    const WM_CLOSE: u32 = 0x0010;
    const WM_SETFONT: u32 = 0x0030;
    const EM_SETSEL: u32 = 0x00B1;
    const DEFAULT_GUI_FONT: i32 = 17;

    const WS_CHILD: u32 = 0x4000_0000;
    const WS_VISIBLE: u32 = 0x1000_0000;
    const WS_POPUP: u32 = 0x8000_0000;
    const WS_CAPTION: u32 = 0x00C0_0000;
    const WS_SYSMENU: u32 = 0x0008_0000;
    const WS_BORDER: u32 = 0x0080_0000;
    const WS_TABSTOP: u32 = 0x0001_0000;
    const WS_GROUP: u32 = 0x0002_0000;
    const DS_MODALFRAME: u32 = 0x0000_0080;
    const DS_CENTER: u32 = 0x0000_0800;
    const SS_LEFT: u32 = 0x0000_0000;
    const SS_NOPREFIX: u32 = 0x0000_0080;
    const ES_AUTOHSCROLL: u32 = 0x0000_0080;
    const BS_DEFPUSHBUTTON: u32 = 0x0000_0001;
    const BS_PUSHBUTTON: u32 = 0x0000_0000;

    const ATOM_BUTTON: u16 = 0x0080;
    const ATOM_EDIT: u16 = 0x0081;
    const ATOM_STATIC: u16 = 0x0082;

    const STATIC_ID: i32 = 1000;
    const EDIT_ID: i32 = 1001;
    const BUTTON_BASE_ID: i32 = 2000;

    struct DialogCtx {
        base_id: i32,
        button_count: i32,
        edit_id: i32,
        text: String,
        result: i64,
    }

    struct Builder {
        buf: Vec<u8>,
    }

    impl Builder {
        fn new() -> Self {
            Builder { buf: Vec::new() }
        }
        fn u16(&mut self, v: u16) {
            self.buf.extend_from_slice(&v.to_le_bytes());
        }
        fn u32(&mut self, v: u32) {
            self.buf.extend_from_slice(&v.to_le_bytes());
        }
        fn align4(&mut self) {
            while self.buf.len() % 4 != 0 {
                self.buf.push(0);
            }
        }
        fn wstr(&mut self, s: &str) {
            for u in s.encode_utf16() {
                self.u16(u);
            }
            self.u16(0);
        }
    }

    struct ItemDef {
        style: u32,
        x: u16,
        y: u16,
        cx: u16,
        cy: u16,
        id: i32,
        class_atom: u16,
        text: String,
    }

    fn build_dialog(caption: &str, w: u16, h: u16, items: &[ItemDef]) -> Vec<u8> {
        let mut b = Builder::new();
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | DS_MODALFRAME | DS_CENTER;
        b.u32(style);
        b.u32(0);
        b.u16(items.len() as u16);
        b.u16(0);
        b.u16(0);
        b.u16(w);
        b.u16(h);
        b.u16(0);
        b.u16(0);
        b.wstr(caption);
        b.align4();
        for it in items {
            b.align4();
            b.u32(it.style);
            b.u32(0);
            b.u16(it.x);
            b.u16(it.y);
            b.u16(it.cx);
            b.u16(it.cy);
            b.u16(it.id as u16);
            b.u16(0xFFFF);
            b.u16(it.class_atom);
            b.wstr(&it.text);
            b.u16(0);
        }
        b.align4();
        b.buf
    }

    unsafe extern "system" fn dlg_proc(hwnd: Hwnd, msg: u32, wp: usize, lp: isize) -> isize {
        if msg == WM_INITDIALOG {
            let ctx = &mut *(lp as *mut DialogCtx);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, lp);
            let font = GetStockObject(DEFAULT_GUI_FONT);
            SendMessageW(hwnd, WM_SETFONT, font as usize, 1);
            let static_h = GetDlgItem(hwnd, STATIC_ID);
            if static_h != 0 {
                SendMessageW(static_h, WM_SETFONT, font as usize, 1);
            }
            for i in 0..ctx.button_count {
                let h = GetDlgItem(hwnd, ctx.base_id + i);
                if h != 0 {
                    SendMessageW(h, WM_SETFONT, font as usize, 1);
                }
            }
            if ctx.edit_id != 0 {
                let h = GetDlgItem(hwnd, ctx.edit_id);
                if h != 0 {
                    let wide: Vec<u16> = ctx.text.encode_utf16().chain(std::iter::once(0)).collect();
                    SetDlgItemTextW(hwnd, ctx.edit_id, wide.as_ptr());
                    SendMessageW(h, WM_SETFONT, font as usize, 1);
                    SetFocus(h);
                    SendMessageW(h, EM_SETSEL as u32, 0, -1);
                }
            }
            return 1;
        }
        if msg == WM_COMMAND {
            let id = (wp & 0xFFFF) as i32;
            let code = ((wp >> 16) & 0xFFFF) as u32;
            if code == 0 {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DialogCtx;
                if !ptr.is_null() {
                    let ctx = &mut *ptr;
                    if id >= ctx.base_id && id < ctx.base_id + ctx.button_count {
                        if ctx.edit_id != 0 && id == ctx.base_id {
                            let h = GetDlgItem(hwnd, ctx.edit_id);
                            if h != 0 {
                                let len = GetWindowTextLengthW(h).max(0) as usize;
                                let mut buf = vec![0u16; len + 1];
                                let got = GetWindowTextW(h, buf.as_mut_ptr(), len as i32 + 1).max(0) as usize;
                                ctx.text = String::from_utf16_lossy(&buf[..got.min(len)]);
                            }
                        }
                        ctx.result = (id - ctx.base_id) as i64;
                        EndDialog(hwnd, 1);
                        return 1;
                    }
                }
            }
            return 0;
        }
        if msg == WM_CLOSE {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DialogCtx;
            if !ptr.is_null() {
                (*ptr).result = -1;
            }
            EndDialog(hwnd, 0);
            return 1;
        }
        0
    }

    fn text_metrics(text: &str) -> (u16, u16) {
        let lines = text.split('\n');
        let mut line_count = 0u16;
        let mut max_chars = 0usize;
        for line in lines {
            line_count = line_count.saturating_add(1);
            max_chars = max_chars.max(line.chars().count());
        }
        let width = (max_chars as u32 * 4 + 40).clamp(160, 460) as u16;
        let height = (line_count.max(1) as u32 * 11 + 8).clamp(14, 160) as u16;
        (width, height)
    }

    pub fn message_box(text: &str, caption: &str, labels: &[String]) -> usize {
        if labels.is_empty() {
            return 0;
        }
        let (text_w, text_h) = text_metrics(text);
        let mut btn_widths = Vec::with_capacity(labels.len());
        let mut btn_total = 0u32;
        for label in labels {
            let w = (label.chars().count() as u32 * 4 + 24).clamp(44, 120);
            btn_widths.push(w);
            btn_total += w + 6;
        }
        let width = text_w.max(btn_total.min(500) as u16 + 20);
        let button_y = 10 + text_h as u32 + 6;
        let height = (button_y + 18 + 8) as u16;
        let mut items = Vec::new();
        items.push(ItemDef {
            style: WS_CHILD | WS_VISIBLE | SS_LEFT | SS_NOPREFIX,
            x: 10,
            y: 8,
            cx: width.saturating_sub(20),
            cy: text_h,
            id: STATIC_ID,
            class_atom: ATOM_STATIC,
            text: text.to_string(),
        });
        let mut x = ((width as u32).saturating_sub(btn_total.min(width as u32 - 12)) / 2).max(6);
        for (i, label) in labels.iter().enumerate() {
            let w = btn_widths[i] as u16;
            let mut style = WS_CHILD | WS_VISIBLE | WS_TABSTOP;
            style |= if i == 0 {
                BS_DEFPUSHBUTTON | WS_GROUP
            } else {
                BS_PUSHBUTTON
            };
            items.push(ItemDef {
                style,
                x: x as u16,
                y: button_y as u16,
                cx: w,
                cy: 14,
                id: BUTTON_BASE_ID + i as i32,
                class_atom: ATOM_BUTTON,
                text: label.clone(),
            });
            x += w as u32 + 6;
            if x + w as u32 > width as u32 {
                break;
            }
        }
        let count = items.len() as i32 - 1;
        let tpl = build_dialog(caption, width, height, &items);
        let mut ctx = DialogCtx {
            base_id: BUTTON_BASE_ID,
            button_count: count,
            edit_id: 0,
            text: String::new(),
            result: -1,
        };
        let r = unsafe {
            DialogBoxIndirectParamW(
                0,
                tpl.as_ptr() as *const c_void,
                0,
                Some(dlg_proc),
                &mut ctx as *mut DialogCtx as isize,
            )
        };
        if r == 0 || ctx.result < 0 || (ctx.result as usize) >= labels.len() {
            0
        } else {
            ctx.result as usize
        }
    }

    pub fn input_box(caption: &str, prompt: &str, initial: &str) -> Option<String> {
        let (text_w, text_h) = text_metrics(prompt);
        let width = text_w.max(200);
        let edit_y = 8 + text_h as u32 + 4;
        let button_y = edit_y + 20;
        let height = (button_y + 16 + 8) as u16;
        let mut items = Vec::new();
        items.push(ItemDef {
            style: WS_CHILD | WS_VISIBLE | SS_LEFT | SS_NOPREFIX,
            x: 10,
            y: 8,
            cx: width.saturating_sub(20),
            cy: text_h,
            id: STATIC_ID,
            class_atom: ATOM_STATIC,
            text: prompt.to_string(),
        });
        items.push(ItemDef {
            style: WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL,
            x: 10,
            y: edit_y as u16,
            cx: width.saturating_sub(20),
            cy: 14,
            id: EDIT_ID,
            class_atom: ATOM_EDIT,
            text: initial.to_string(),
        });
        let bw = 50u16;
        let labels = ["OK", "Cancel"];
        let total = bw as u32 * 2 + 8;
        let mut x = ((width as u32).saturating_sub(total) / 2).max(6);
        for (i, label) in labels.iter().enumerate() {
            let mut style = WS_CHILD | WS_VISIBLE | WS_TABSTOP;
            style |= if i == 0 {
                BS_DEFPUSHBUTTON | WS_GROUP
            } else {
                BS_PUSHBUTTON
            };
            items.push(ItemDef {
                style,
                x: x as u16,
                y: button_y as u16,
                cx: bw,
                cy: 14,
                id: BUTTON_BASE_ID + i as i32,
                class_atom: ATOM_BUTTON,
                text: (*label).to_string(),
            });
            x += bw as u32 + 8;
        }
        let tpl = build_dialog(caption, width, height, &items);
        let mut ctx = DialogCtx {
            base_id: BUTTON_BASE_ID,
            button_count: 2,
            edit_id: EDIT_ID,
            text: initial.to_string(),
            result: -1,
        };
        let r = unsafe {
            DialogBoxIndirectParamW(
                0,
                tpl.as_ptr() as *const c_void,
                0,
                Some(dlg_proc),
                &mut ctx as *mut DialogCtx as isize,
            )
        };
        if r != 0 && ctx.result == 0 {
            Some(ctx.text)
        } else {
            None
        }
    }
}

fn show_choice(caption: &str, text: &str, labels: &[String]) -> usize {
    if labels.is_empty() {
        return 0;
    }
    if headless_dialogs() {
        return 0;
    }
    #[cfg(windows)]
    {
        return win32_ui::message_box(text, caption, labels);
    }
    #[cfg(not(windows))]
    {
        let _ = (caption, text);
        0
    }
}

fn show_input(caption: &str, prompt: &str, value: &mut String) -> bool {
    if headless_dialogs() {
        return true;
    }
    #[cfg(windows)]
    {
        match win32_ui::input_box(caption, prompt, value) {
            Some(s) => {
                *value = s;
                true
            }
            None => false,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (caption, prompt, value);
        true
    }
}

// ---------------------------------------------------------------------------
// Item model
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct PItem {
    id: i64,
    cls: i64,
    style: u32,
    x: i64,
    y: i64,
    cx: i64,
    cy: i64,
    title: String,
    text: String,
    strings: Vec<String>,
    sel: i64,
    check: i64,
    enabled: bool,
}

impl Default for PItem {
    fn default() -> Self {
        PItem {
            id: -1,
            cls: 0,
            style: 0,
            x: 0,
            y: 0,
            cx: 0,
            cy: 0,
            title: String::new(),
            text: String::new(),
            strings: Vec::new(),
            sel: -1,
            check: 0,
            enabled: true,
        }
    }
}

fn class_from_name(name: &str) -> i64 {
    match name.to_ascii_lowercase().as_str() {
        "button" => WND_BUTTON,
        "edit" => WND_EDIT,
        "static" => WND_STATIC,
        "listbox" => WND_LISTBOX,
        "scrollbar" => WND_SCROLLBAR,
        "combobox" => WND_COMBOBOX,
        _ => 0,
    }
}

fn class_name(cls: i64) -> &'static str {
    match cls {
        WND_BUTTON => "button",
        WND_EDIT => "edit",
        WND_STATIC => "static",
        WND_LISTBOX => "listbox",
        WND_SCROLLBAR => "scrollbar",
        WND_COMBOBOX => "combobox",
        _ => "",
    }
}

fn is_checkable(item: &PItem) -> bool {
    if item.cls != WND_BUTTON {
        return false;
    }
    let ty = (item.style & BS_TYPEMASK) as i64;
    ty == BS_CHECKBOX || ty == BS_AUTOCHECKBOX || ty == BS_RADIOBUTTON || ty == BS_AUTORADIOBUTTON
}

fn is_push_button(item: &PItem) -> bool {
    if item.cls != WND_BUTTON {
        return false;
    }
    let ty = (item.style & BS_TYPEMASK) as i64;
    ty == BS_PUSHBUTTON || ty == BS_DEFPUSHBUTTON
}

fn atoi_like(s: &str) -> i64 {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && (bytes[i] as char).is_ascii_whitespace() {
        i += 1;
    }
    let mut neg = false;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        neg = bytes[i] == b'-';
        i += 1;
    }
    let mut val: i64 = 0;
    while i < bytes.len() && (bytes[i] as char).is_ascii_digit() {
        val = val.saturating_mul(10).saturating_add((bytes[i] - b'0') as i64);
        i += 1;
    }
    if neg {
        -val
    } else {
        val
    }
}

// ---------------------------------------------------------------------------
// Native state
// ---------------------------------------------------------------------------

struct Win32DialogState {
    owner: Option<ObjId>,
    objthis: Option<ObjId>,
    modeless: bool,
    opened: bool,
    progress_mode: bool,
    progress_canceled: bool,
    progress_value: f32,
    result_id: i64,
    win_x: i64,
    win_y: i64,
    win_w: i64,
    win_h: i64,
    title: String,
    dlg_cx: i64,
    dlg_cy: i64,
    items: Vec<PItem>,
    item_map: HashMap<i64, usize>,
    tabs: Vec<String>,
    cur_tab: i64,
    icon_bitmap: Option<Value>,
}

impl Default for Win32DialogState {
    fn default() -> Self {
        Win32DialogState {
            owner: None,
            objthis: None,
            modeless: false,
            opened: false,
            progress_mode: false,
            progress_canceled: false,
            progress_value: 0.0,
            result_id: 0,
            win_x: 0,
            win_y: 0,
            win_w: 0,
            win_h: 0,
            title: String::new(),
            dlg_cx: 0,
            dlg_cy: 0,
            items: Vec::new(),
            item_map: HashMap::new(),
            tabs: Vec::new(),
            cur_tab: 0,
            icon_bitmap: None,
        }
    }
}

impl NativeState for Win32DialogState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        if let Some(o) = self.owner {
            out.push(o);
        }
        if let Some(o) = self.objthis {
            out.push(o);
        }
        if let Some(Value::Object(o)) = &self.icon_bitmap {
            out.push(*o);
        }
    }
}

impl Win32DialogState {
    fn find_item(&self, id: i64) -> Option<&PItem> {
        let &idx = self.item_map.get(&id)?;
        self.items.get(idx)
    }
    fn find_item_mut(&mut self, id: i64) -> Option<&mut PItem> {
        let &idx = self.item_map.get(&id)?;
        self.items.get_mut(idx)
    }
}

#[derive(Default)]
struct HeaderState {
    title: String,
    cx: i64,
    cy: i64,
    point_size: i64,
    dlg_items: i64,
}
impl NativeState for HeaderState {}

#[derive(Default)]
struct ItemsState {
    item: PItem,
}
impl NativeState for ItemsState {}

#[derive(Default)]
struct BitmapState {
    layer: Option<ObjId>,
}
impl NativeState for BitmapState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        if let Some(o) = self.layer {
            out.push(o);
        }
    }
}

#[derive(Default)]
struct SolidBrushState {
    color: u32,
}
impl NativeState for SolidBrushState {}


enum BlobMem {
    Owned(Vec<u8>),
    Raw(usize),
}
impl Default for BlobMem {
    fn default() -> Self {
        BlobMem::Owned(Vec::new())
    }
}
#[derive(Default)]
struct BlobState {
    mem: BlobMem,
}
impl NativeState for BlobState {}

// ---------------------------------------------------------------------------
// TJS property helpers
// ---------------------------------------------------------------------------

fn prop_int(vm: &mut Vm, obj: ObjId, name: &str, def: i64) -> i64 {
    match vm.get_property(obj, name) {
        Ok(Value::Integer(i)) => i,
        Ok(Value::Real(r)) => r as i64,
        _ => def,
    }
}

fn prop_str(vm: &mut Vm, obj: ObjId, name: &str) -> String {
    match vm.get_property(obj, name) {
        Ok(Value::String(s)) => s.to_string(),
        _ => String::new(),
    }
}

fn arg_int(args: &[Value], idx: usize, def: i64) -> i64 {
    args.get(idx).map(tjs2::ops::to_integer).unwrap_or(def)
}

fn arg_bool(args: &[Value], idx: usize) -> bool {
    args.get(idx).map(tjs2::ops::truthy).unwrap_or(false)
}

fn arg_string(args: &[Value], idx: usize) -> String {
    match args.get(idx) {
        Some(Value::String(s)) => s.to_string(),
        Some(Value::Void) | Some(Value::Null) | None => String::new(),
        Some(v) => tjs2::ops::to_string(v),
    }
}

fn dict_ints(vm: &mut Vm, entries: &[(&str, i64)]) -> Value {
    let v = tjs2::new_dictionary(vm);
    if let Value::Object(id) = v {
        for (k, val) in entries {
            vm.put_prop(id, k, Value::Integer(*val));
        }
        Value::Object(id)
    } else {
        Value::Void
    }
}

fn rect_dict(vm: &mut Vm, l: i64, t: i64, w: i64, h: i64) -> Value {
    dict_ints(
        vm,
        &[("left", l), ("top", t), ("right", l + w), ("bottom", t + h)],
    )
}

fn wide_cache() -> &'static Mutex<Vec<Box<[u16]>>> {
    static WIDE_CACHE: Mutex<Vec<Box<[u16]>>> = Mutex::new(Vec::new());
    &WIDE_CACHE
}

fn keep_wide(s: &str) -> usize {
    let v: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let b: Box<[u16]> = v.into_boxed_slice();
    let ptr = b.as_ptr() as usize;
    let mut c = wide_cache().lock().unwrap_or_else(|e| e.into_inner());
    c.push(b);
    if c.len() > 64 {
        c.remove(0);
    }
    ptr
}

// ---------------------------------------------------------------------------
// Dialog form semantics
// ---------------------------------------------------------------------------

fn dialog_callback(vm: &mut Vm, this: ObjId, event: &str, args: Vec<Value>) -> bool {
    let target = match vm.native_state::<Win32DialogState>(this) {
        Ok(st) => st.owner.or(st.objthis).unwrap_or(this),
        Err(_) => this,
    };
    match vm.has_member(target, event) {
        Ok(true) => {}
        _ => return false,
    }
    match vm.invoke_member(target, event, args) {
        Ok(v) => tjs2::ops::to_integer(&v) != 0,
        Err(_) => false,
    }
}

fn prompt_item(
    title: &str,
    item: &PItem,
    label: &str,
    items: &mut [PItem],
    item_map: &HashMap<i64, usize>,
    result_id: &mut i64,
) -> bool {
    let mut prompt = label.to_string();
    if prompt.is_empty() {
        prompt = item.title.clone();
    }
    if prompt.is_empty() {
        prompt = format!("ID {}", item.id);
    }
    match item.cls {
        WND_EDIT => {
            if item.style & ES_READONLY != 0 {
                return true;
            }
            let Some(&idx) = item_map.get(&item.id) else {
                return true;
            };
            let mut value = items[idx].text.clone();
            if !show_input(title, &prompt, &mut value) {
                *result_id = IDCANCEL;
                return false;
            }
            items[idx].text = value;
            true
        }
        WND_COMBOBOX | WND_LISTBOX => {
            let Some(&idx) = item_map.get(&item.id) else {
                return true;
            };
            let dropdown_list =
                item.cls == WND_COMBOBOX && (item.style & CBS_TYPEMASK) == CBS_DROPDOWNLIST;
            if dropdown_list || item.cls == WND_LISTBOX {
                if items[idx].strings.is_empty() {
                    return true;
                }
                let mut text = prompt.clone();
                text.push('\n');
                for (i, s) in items[idx].strings.iter().enumerate() {
                    text.push_str(&format!("{}: {}\n", i, s));
                }
                text.push_str("输入序号");
                let mut value = (if items[idx].sel < 0 { 0 } else { items[idx].sel }).to_string();
                if !show_input(title, &text, &mut value) {
                    *result_id = IDCANCEL;
                    return false;
                }
                let sel = atoi_like(&value);
                if sel >= 0 && (sel as usize) < items[idx].strings.len() {
                    items[idx].sel = sel;
                }
                true
            } else {
                let mut value = items[idx].text.clone();
                if !show_input(title, &prompt, &mut value) {
                    *result_id = IDCANCEL;
                    return false;
                }
                items[idx].text = value;
                true
            }
        }
        _ => true,
    }
}

fn dialog_run_form(vm: &mut Vm, this: ObjId) -> Result<i64, TjsThrow> {
    let (title, mut items, item_map) = {
        let st = vm.native_state::<Win32DialogState>(this)?;
        (st.title.clone(), st.items.clone(), st.item_map.clone())
    };
    let mut result_id = 0i64;
    let mut label = String::new();
    let mut aborted = false;
    for i in 0..items.len() {
        let item = items[i].clone();
        if item.cls == WND_STATIC
            || (item.cls == WND_BUTTON && (item.style & BS_TYPEMASK) as i64 == BS_GROUPBOX)
        {
            if !item.title.is_empty() {
                label = item.title.clone();
            }
            continue;
        }
        if is_checkable(&item) {
            if let Some(&idx) = item_map.get(&item.id) {
                let text = if label.is_empty() {
                    item.title.clone()
                } else {
                    label.clone()
                };
                let buttons = vec!["是".to_string(), "否".to_string()];
                if show_choice(&title, &text, &buttons) == 0 {
                    items[idx].check = 1;
                }
            }
            continue;
        }
        if !prompt_item(&title, &item, &label, &mut items, &item_map, &mut result_id) {
            aborted = true;
            break;
        }
    }
    if !aborted {
        let buttons: Vec<(i64, String)> = items
            .iter()
            .filter(|it| is_push_button(it))
            .map(|it| {
                let label = if it.title.is_empty() {
                    format!("ID {}", it.id)
                } else {
                    it.title.clone()
                };
                (it.id, label)
            })
            .collect();
        if buttons.is_empty() {
            result_id = IDOK;
        } else if buttons.len() == 1 {
            result_id = buttons[0].0;
        } else {
            let labels: Vec<String> = buttons.iter().map(|b| b.1.clone()).collect();
            let idx = show_choice(&title, "请选择操作", &labels);
            let idx = idx.min(buttons.len() - 1);
            result_id = buttons[idx].0;
        }
    }
    let st = vm.native_state_mut::<Win32DialogState>(this)?;
    st.items = items;
    Ok(result_id)
}

fn dialog_open_impl(vm: &mut Vm, this: ObjId) -> Result<i64, TjsThrow> {
    if vm.native_state::<Win32DialogState>(this)?.opened {
        return Ok(vm.native_state::<Win32DialogState>(this)?.result_id);
    }
    dialog_callback(
        vm,
        this,
        "onInit",
        vec![
            Value::Integer(WM_INITDIALOG),
            Value::Integer(0),
            Value::Integer(0),
        ],
    );
    {
        let st = vm.native_state_mut::<Win32DialogState>(this)?;
        st.win_w = st.dlg_cx;
        st.win_h = st.dlg_cy;
        if st.modeless {
            st.opened = true;
            st.result_id = 0;
            return Ok(0);
        }
    }
    let result_id = dialog_run_form(vm, this)?;
    {
        let st = vm.native_state_mut::<Win32DialogState>(this)?;
        st.result_id = result_id;
        st.opened = true;
    }
    dialog_callback(
        vm,
        this,
        "onCommand",
        vec![
            Value::Integer(0x0111),
            Value::Integer(result_id),
            Value::Integer(0),
        ],
    );
    let still_open = vm.native_state::<Win32DialogState>(this)?.opened;
    if still_open {
        let target = {
            let st = vm.native_state::<Win32DialogState>(this)?;
            st.owner.or(st.objthis).unwrap_or(this)
        };
        let _ = vm.invoke_member(target, "close", vec![Value::Integer(result_id)]);
        vm.native_state_mut::<Win32DialogState>(this)?.opened = false;
    }
    Ok(result_id)
}

// ---------------------------------------------------------------------------
// WIN32Dialog methods
// ---------------------------------------------------------------------------

fn dialog_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("Invalid argument count"));
    }
    let owner = args.first().and_then(|v| v.as_object());
    let st = vm.native_state_mut::<Win32DialogState>(this)?;
    if let Some(o) = owner {
        st.owner = Some(o);
    }
    Ok(Value::Void)
}

fn dialog_make_template(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("Invalid argument count"));
    }
    let Some(head_obj) = args[0].as_object() else {
        return Err(TjsThrow::error("invalid parameter"));
    };
    let (title, cx, cy) = {
        let Ok(head) = vm.native_state::<HeaderState>(head_obj) else {
            return Err(TjsThrow::error("invalid parameter"));
        };
        (head.title.clone(), head.cx, head.cy)
    };
    let mut items: Vec<PItem> = Vec::new();
    for arg in args.iter().skip(1) {
        let Some(obj) = arg.as_object() else { continue };
        let Ok(item_state) = vm.native_state::<ItemsState>(obj) else {
            continue;
        };
        let mut copy = item_state.item.clone();
        if copy.text.is_empty() && !copy.title.is_empty() {
            copy.text = copy.title.clone();
        }
        items.push(copy);
    }
    let mut map = HashMap::new();
    for (i, it) in items.iter().enumerate() {
        if it.id >= 0 {
            map.insert(it.id, i);
        }
    }
    let st = vm.native_state_mut::<Win32DialogState>(this)?;
    st.title = title;
    st.dlg_cx = cx;
    st.dlg_cy = cy;
    st.items = items;
    st.item_map = map;
    Ok(Value::Void)
}

fn dialog_open(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    vm.native_state_mut::<Win32DialogState>(this)?.objthis = Some(this);
    let ret = dialog_open_impl(vm, this)?;
    Ok(Value::Integer(ret))
}

fn dialog_close(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let id = arg_int(args, 0, 0);
    let st = vm.native_state_mut::<Win32DialogState>(this)?;
    if !st.opened {
        return Ok(Value::Integer(0));
    }
    st.opened = false;
    Ok(Value::Integer(id))
}

fn dialog_get_item(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let id = arg_int(args, 0, 0);
    let st = vm.native_state::<Win32DialogState>(this)?;
    Ok(Value::Integer(if st.item_map.contains_key(&id) { id } else { 0 }))
}

fn dialog_get_item_id(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(arg_int(args, 0, 0)))
}

fn dialog_get_item_class_name(
    vm: &mut Vm,
    this: ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    let id = arg_int(args, 0, 0);
    let st = vm.native_state::<Win32DialogState>(this)?;
    match st.find_item(id) {
        Some(item) => Ok(Value::string(class_name(item.cls))),
        None => Ok(Value::Void),
    }
}

fn dialog_get_item_long(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let id = arg_int(args, 0, 0);
    let index = arg_int(args, 1, 0);
    let st = vm.native_state::<Win32DialogState>(this)?;
    let Some(item) = st.find_item(id) else {
        return Ok(Value::Integer(0));
    };
    let v = match index {
        -16 | -20 => item.style as i64,
        -12 => item.id,
        _ => 0,
    };
    Ok(Value::Integer(v))
}

fn dialog_set_item_long(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let id = arg_int(args, 0, 0);
    let index = arg_int(args, 1, 0);
    let value = arg_int(args, 2, 0);
    let st = vm.native_state_mut::<Win32DialogState>(this)?;
    let Some(item) = st.find_item_mut(id) else {
        return Ok(Value::Integer(0));
    };
    let old = match index {
        -16 | -20 => item.style as i64,
        -12 => item.id,
        _ => 0,
    };
    if index == -16 {
        item.style = value as u32;
    }
    Ok(Value::Integer(old))
}

fn dialog_get_item_int(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let id = arg_int(args, 0, 0);
    let st = vm.native_state::<Win32DialogState>(this)?;
    Ok(Value::Integer(match st.find_item(id) {
        Some(item) => atoi_like(&item.text),
        None => 0,
    }))
}

fn dialog_set_item_int(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let id = arg_int(args, 0, 0);
    let value = arg_int(args, 1, 0);
    let st = vm.native_state_mut::<Win32DialogState>(this)?;
    if let Some(item) = st.find_item_mut(id) {
        item.text = value.to_string();
    }
    Ok(Value::Void)
}

fn dialog_get_item_text(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let id = arg_int(args, 0, 0);
    let st = vm.native_state::<Win32DialogState>(this)?;
    if id == 0 {
        return Ok(Value::string(st.title.clone()));
    }
    match st.find_item(id) {
        Some(item) => Ok(Value::string(item.text.clone())),
        None => Ok(Value::string("")),
    }
}

fn dialog_set_item_text(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let id = arg_int(args, 0, 0);
    let text = arg_string(args, 1);
    let st = vm.native_state_mut::<Win32DialogState>(this)?;
    if id == 0 {
        st.title = text;
    } else if let Some(item) = st.find_item_mut(id) {
        item.text = text;
    }
    Ok(Value::Void)
}

fn dialog_set_item_enabled(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let id = arg_int(args, 0, 0);
    let en = arg_bool(args, 1);
    let st = vm.native_state_mut::<Win32DialogState>(this)?;
    if let Some(item) = st.find_item_mut(id) {
        item.enabled = en;
    }
    Ok(Value::Void)
}

fn dialog_get_item_enabled(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let id = arg_int(args, 0, 0);
    let st = vm.native_state::<Win32DialogState>(this)?;
    Ok(Value::bool(
        st.find_item(id).map(|i| i.enabled).unwrap_or(false),
    ))
}

fn dialog_set_item_pos(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let id = arg_int(args, 0, 0);
    let x = arg_int(args, 1, 0);
    let y = arg_int(args, 2, 0);
    let st = vm.native_state_mut::<Win32DialogState>(this)?;
    if let Some(item) = st.find_item_mut(id) {
        item.x = x;
        item.y = y;
    }
    Ok(Value::Void)
}

fn dialog_set_item_size(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let id = arg_int(args, 0, 0);
    let w = arg_int(args, 1, 0);
    let h = arg_int(args, 2, 0);
    let st = vm.native_state_mut::<Win32DialogState>(this)?;
    if let Some(item) = st.find_item_mut(id) {
        item.cx = w;
        item.cy = h;
    }
    Ok(Value::Void)
}

fn dialog_item_rect_getter(
    vm: &mut Vm,
    this: ObjId,
    args: &[Value],
    field: fn(&PItem) -> i64,
) -> Result<Value, TjsThrow> {
    let id = arg_int(args, 0, 0);
    let st = vm.native_state::<Win32DialogState>(this)?;
    Ok(Value::Integer(
        st.find_item(id).map(field).unwrap_or(0),
    ))
}

fn dialog_item_left(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dialog_item_rect_getter(vm, this, args, |i| i.x)
}
fn dialog_item_top(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dialog_item_rect_getter(vm, this, args, |i| i.y)
}
fn dialog_item_width(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dialog_item_rect_getter(vm, this, args, |i| i.cx)
}
fn dialog_item_height(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    dialog_item_rect_getter(vm, this, args, |i| i.cy)
}

fn dialog_is_existent_item(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let id = arg_int(args, 0, 0);
    let st = vm.native_state::<Win32DialogState>(this)?;
    Ok(Value::bool(id == 0 || st.item_map.contains_key(&id)))
}

fn dialog_send_item_message(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("Invalid argument count"));
    }
    let id = arg_int(args, 0, 0);
    let msg = arg_int(args, 1, 0);
    let wp = arg_int(args, 2, 0);
    let (is_str, lps, lpn) = match args.get(3) {
        Some(Value::String(s)) => (true, s.to_string(), 0i64),
        Some(v) if !v.is_void() => (false, String::new(), tjs2::ops::to_integer(v)),
        _ => (false, String::new(), 0),
    };
    let st = vm.native_state_mut::<Win32DialogState>(this)?;
    let Some(item) = st.find_item_mut(id) else {
        // Missing items still answer queries with defaults, writes are no-ops.
        return Ok(Value::Integer(match msg {
            LB_GETCURSEL | CB_GETCURSEL => -1,
            _ => 0,
        }));
    };
    let result = match msg {
        BM_GETCHECK | BM_GETSTATE => item.check,
        BM_SETCHECK | BM_SETSTATE => {
            item.check = wp;
            0
        }
        BM_CLICK | BM_SETSTYLE => 0,
        LB_ADDSTRING | CB_ADDSTRING => {
            item.strings
                .push(if is_str { lps } else { lpn.to_string() });
            (item.strings.len() - 1) as i64
        }
        LB_INSERTSTRING | CB_INSERTSTRING => {
            let s = if is_str { lps } else { lpn.to_string() };
            let mut at = wp;
            if at < 0 || at as usize > item.strings.len() {
                at = item.strings.len() as i64;
            }
            item.strings.insert(at as usize, s);
            at
        }
        LB_GETCOUNT | CB_GETCOUNT => item.strings.len() as i64,
        LB_GETCURSEL | CB_GETCURSEL => item.sel,
        LB_SETCURSEL | CB_SETCURSEL => {
            item.sel = wp;
            0
        }
        LB_GETSEL => {
            if wp == item.sel {
                1
            } else {
                0
            }
        }
        LB_RESETCONTENT | CB_RESETCONTENT => {
            item.strings.clear();
            item.sel = -1;
            0
        }
        SBM_SETPOS => {
            item.check = wp;
            0
        }
        SBM_GETPOS => item.check,
        _ => 0,
    };
    Ok(Value::Integer(result))
}

fn dialog_get_base_units(vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(dict_ints(vm, &[("h", 8), ("v", 16)]))
}

fn dialog_map_rect(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(obj) = args.first().and_then(|v| v.as_object()) else {
        return Ok(Value::Void);
    };
    let left = prop_int(vm, obj, "left", 0) * 2;
    let top = prop_int(vm, obj, "top", 0) * 2;
    let right = prop_int(vm, obj, "right", 0) * 2;
    let bottom = prop_int(vm, obj, "bottom", 0) * 2;
    Ok(dict_ints(
        vm,
        &[("left", left), ("top", top), ("right", right), ("bottom", bottom)],
    ))
}

fn dialog_set_pos(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let x = arg_int(args, 0, 0);
    let y = arg_int(args, 1, 0);
    let st = vm.native_state_mut::<Win32DialogState>(this)?;
    st.win_x = x;
    st.win_y = y;
    Ok(Value::Void)
}

fn dialog_set_size(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let w = arg_int(args, 0, 0);
    let h = arg_int(args, 1, 0);
    let st = vm.native_state_mut::<Win32DialogState>(this)?;
    st.win_w = w;
    st.win_h = h;
    Ok(Value::Void)
}

fn dialog_get_left(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<Win32DialogState>(this)?.win_x))
}
fn dialog_get_top(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<Win32DialogState>(this)?.win_y))
}
fn dialog_get_width(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<Win32DialogState>(this)?.win_w))
}
fn dialog_get_height(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<Win32DialogState>(this)?.win_h))
}

fn dialog_get_window_rect(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let (x, y, w, h) = {
        let st = vm.native_state::<Win32DialogState>(this)?;
        (st.win_x, st.win_y, st.win_w, st.win_h)
    };
    Ok(rect_dict(vm, x, y, w, h))
}

fn dialog_get_client_rect(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let (w, h) = {
        let st = vm.native_state::<Win32DialogState>(this)?;
        (st.win_w, st.win_h)
    };
    Ok(rect_dict(vm, 0, 0, w, h))
}

fn dialog_get_modeless(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<Win32DialogState>(this)?.modeless))
}
fn dialog_set_modeless(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let b = tjs2::ops::truthy(&val);
    vm.native_state_mut::<Win32DialogState>(this)?.modeless = b;
    Ok(())
}

fn dialog_get_hwnd(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(
        if vm.native_state::<Win32DialogState>(this)?.opened {
            1
        } else {
            0
        },
    ))
}

fn dialog_is_valid(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<Win32DialogState>(this)?.opened))
}

fn dialog_get_icon(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(vm
        .native_state::<Win32DialogState>(this)?
        .icon_bitmap
        .clone()
        .unwrap_or(Value::Void))
}

fn dialog_set_icon(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let st = vm.native_state_mut::<Win32DialogState>(this)?;
    st.icon_bitmap = match val {
        Value::Void | Value::Null => None,
        v => Some(v),
    };
    Ok(())
}

fn dialog_get_progress(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(
        vm.native_state::<Win32DialogState>(this)?.progress_mode,
    ))
}
fn dialog_get_progress_value(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Real(
        vm.native_state::<Win32DialogState>(this)?.progress_value as f64,
    ))
}
fn dialog_set_progress_value(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<Win32DialogState>(this)?.progress_value = tjs2::ops::to_real(&val) as f32;
    Ok(())
}
fn dialog_get_progress_canceled(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(
        vm.native_state::<Win32DialogState>(this)?.progress_canceled,
    ))
}
fn dialog_set_progress_canceled(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<Win32DialogState>(this)?.progress_canceled = tjs2::ops::truthy(&val);
    Ok(())
}

fn dialog_open_progress(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("Invalid argument count"));
    }
    {
        let st = vm.native_state_mut::<Win32DialogState>(this)?;
        st.objthis = Some(this);
        st.progress_mode = true;
        st.progress_value = 0.0;
        st.progress_canceled = false;
    }
    dialog_callback(
        vm,
        this,
        "onInit",
        vec![
            Value::Integer(WM_INITDIALOG),
            Value::Integer(0),
            Value::Integer(0),
        ],
    );
    Ok(Value::bool(true))
}

fn dialog_close_progress(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    vm.native_state_mut::<Win32DialogState>(this)?.progress_mode = false;
    Ok(Value::Void)
}

fn dialog_get_scroll_info(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let id = arg_int(args, 0, 0);
    let pos = {
        let st = vm.native_state::<Win32DialogState>(this)?;
        st.find_item(id).map(|i| i.check).unwrap_or(0)
    };
    Ok(dict_ints(
        vm,
        &[("pos", pos), ("min", 0), ("max", 100), ("page", 0), ("trackpos", pos)],
    ))
}

fn dialog_set_scroll_info(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("Invalid argument count"));
    }
    let id = arg_int(args, 0, 0);
    let pos = arg_int(args, 1, 0);
    let st = vm.native_state_mut::<Win32DialogState>(this)?;
    if let Some(item) = st.find_item_mut(id) {
        item.check = pos;
    }
    Ok(Value::Integer(0))
}

fn dialog_insert_tab(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let text = arg_string(args, 2);
    let pos = args.get(1);
    let st = vm.native_state_mut::<Win32DialogState>(this)?;
    let mut at = match pos {
        Some(Value::Void) | Some(Value::Null) | None => 0,
        Some(v) => tjs2::ops::to_integer(v),
    };
    if at < 0 || at as usize > st.tabs.len() {
        at = st.tabs.len() as i64;
    }
    st.tabs.insert(at as usize, text);
    Ok(Value::Integer(0))
}

fn dialog_delete_tab(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let at = arg_int(args, 1, 0);
    let st = vm.native_state_mut::<Win32DialogState>(this)?;
    if at >= 0 && (at as usize) < st.tabs.len() {
        st.tabs.remove(at as usize);
    }
    Ok(Value::Integer(0))
}

fn dialog_delete_all_tabs(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state_mut::<Win32DialogState>(this)?;
    st.tabs.clear();
    st.cur_tab = 0;
    Ok(Value::Integer(0))
}

fn dialog_get_cur_sel(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<Win32DialogState>(this)?.cur_tab))
}

fn dialog_set_cur_sel(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let i = match args.get(1) {
        Some(Value::Void) | Some(Value::Null) | None => 0,
        Some(v) => tjs2::ops::to_integer(v),
    };
    vm.native_state_mut::<Win32DialogState>(this)?.cur_tab = i;
    Ok(Value::Integer(0))
}

fn dialog_propsheet_get(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(false))
}

fn dialog_octet_address(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    match args.first() {
        Some(Value::Octet(bytes)) => {
            let ptr = if bytes.is_empty() {
                0
            } else {
                bytes.as_ptr() as usize as i64
            };
            Ok(Value::Integer(ptr))
        }
        _ => Ok(Value::Integer(0)),
    }
}

fn dialog_string_address(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    match args.first() {
        Some(Value::String(s)) => Ok(Value::Integer(keep_wide(s) as i64)),
        _ => Ok(Value::Integer(0)),
    }
}

fn dialog_message_box(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 3 {
        return Err(TjsThrow::error("Invalid argument count"));
    }
    let text = tjs2::ops::to_string(&args[1]);
    let caption = tjs2::ops::to_string(&args[2]);
    let ty = if args.len() >= 4 && !args[3].is_void() {
        tjs2::ops::to_integer(&args[3]) as u32 as i64
    } else {
        MB_OK
    };
    let (buttons, ids): (Vec<String>, Vec<i64>) = match ty & MB_TYPEMASK {
        MB_OKCANCEL => (
            vec!["OK".to_string(), "Cancel".to_string()],
            vec![IDOK, IDCANCEL],
        ),
        MB_ABORTRETRYIGNORE => (
            vec!["Abort".to_string(), "Retry".to_string(), "Ignore".to_string()],
            vec![IDABORT, IDRETRY, IDIGNORE],
        ),
        MB_YESNOCANCEL => (
            vec!["Yes".to_string(), "No".to_string(), "Cancel".to_string()],
            vec![IDYES, IDNO, IDCANCEL],
        ),
        MB_YESNO => (
            vec!["Yes".to_string(), "No".to_string()],
            vec![IDYES, IDNO],
        ),
        MB_RETRYCANCEL => (
            vec!["Retry".to_string(), "Cancel".to_string()],
            vec![IDRETRY, IDCANCEL],
        ),
        MB_CANCELTRYCONTINUE => (
            vec![
                "Cancel".to_string(),
                "Try Again".to_string(),
                "Continue".to_string(),
            ],
            vec![IDCANCEL, IDTRYAGAIN, IDCONTINUE],
        ),
        _ => (vec!["OK".to_string()], vec![IDOK]),
    };
    let idx = show_choice(&caption, &text, &buttons);
    let idx = idx.min(ids.len() - 1);
    Ok(Value::Integer(ids[idx]))
}

fn dialog_choose_color(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let mut color = 0i64;
    let mut has_palette = false;
    let mut palette: Option<ObjId> = None;
    if args.len() >= 2 {
        if let Some(obj) = args[1].as_object() {
            color = prop_int(vm, obj, "color", 0);
            if let Ok(Value::Object(pid)) = vm.get_property(obj, "palette") {
                has_palette = true;
                palette = Some(pid);
            }
        }
    }
    let mut value = format!("{:06X}", color & 0xFFFFFF);
    if !show_input("选择颜色", "输入颜色值（RRGGBB）", &mut value) {
        return Ok(Value::Void);
    }
    let parsed = parse_hex_color(&value);
    let Some(rgb) = parsed else {
        return Ok(Value::Void);
    };
    if has_palette {
        if let Some(pid) = palette {
            let has_items = vm
                .array_items(pid)
                .map(|v| !v.is_empty())
                .or_else(|| vm.get_property(pid, "count").ok().map(|c| tjs2::ops::to_integer(&c) > 0))
                .unwrap_or(false);
            if has_items {
                let _ = vm.set_index(
                    &Value::Object(pid),
                    &Value::Integer(0),
                    Value::Integer(rgb),
                );
            }
        }
    }
    Ok(Value::Integer(rgb))
}

fn parse_hex_color(s: &str) -> Option<i64> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && (bytes[i] as char).is_ascii_whitespace() {
        i += 1;
    }
    let start = i;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let digits_start = i;
    let mut val: u64 = 0;
    while i < bytes.len() {
        let c = bytes[i] as char;
        let d = match c {
            '0'..='9' => (c as u8 - b'0') as u64,
            'a'..='f' => (c as u8 - b'a' + 10) as u64,
            'A'..='F' => (c as u8 - b'A' + 10) as u64,
            _ => break,
        };
        val = val.saturating_mul(16).saturating_add(d);
        i += 1;
    }
    if i == digits_start {
        return None;
    }
    let _ = start;
    if i < bytes.len() && bytes[i] != b' ' {
        return None;
    }
    if val > 0xFFFFFF {
        return None;
    }
    Some(val as i64)
}

// ---------------------------------------------------------------------------
// Header / Items / Bitmap / SolidBrush / Blob methods
// ---------------------------------------------------------------------------

fn header_construct(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn header_store(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(obj) = args.first().and_then(|v| v.as_object()) else {
        return Ok(Value::Void);
    };
    let title = prop_str(vm, obj, "title");
    let cx = prop_int(vm, obj, "cx", 0);
    let cy = prop_int(vm, obj, "cy", 0);
    let point_size = prop_int(vm, obj, "pointSize", 9);
    let st = vm.native_state_mut::<HeaderState>(this)?;
    st.title = title;
    st.cx = cx;
    st.cy = cy;
    st.point_size = point_size;
    Ok(Value::Void)
}

fn header_get_dlg_items(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<HeaderState>(this)?.dlg_items))
}
fn header_set_dlg_items(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<HeaderState>(this)?.dlg_items = tjs2::ops::to_integer(&val);
    Ok(())
}

fn items_construct(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn items_store(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let Some(obj) = args.first().and_then(|v| v.as_object()) else {
        return Ok(Value::Void);
    };
    let mut item = PItem::default();
    item.id = prop_int(vm, obj, "id", -1);
    item.style = prop_int(vm, obj, "style", 0) as u32;
    item.x = prop_int(vm, obj, "x", 0);
    item.y = prop_int(vm, obj, "y", 0);
    item.cx = prop_int(vm, obj, "cx", 0);
    item.cy = prop_int(vm, obj, "cy", 0);
    item.title = prop_str(vm, obj, "title");
    item.cls = match vm.get_property(obj, "windowClass") {
        Ok(Value::String(s)) => class_from_name(&s),
        Ok(Value::Integer(i)) => i,
        Ok(Value::Real(r)) => r as i64,
        _ => 0,
    };
    vm.native_state_mut::<ItemsState>(this)?.item = item;
    Ok(Value::Void)
}

fn bitmap_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let layer = args.first().and_then(|v| v.as_object());
    vm.native_state_mut::<BitmapState>(this)?.layer = layer;
    Ok(Value::Void)
}

fn solid_brush_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let color = args.first().map(tjs2::ops::to_integer).unwrap_or(0) as u32;
    vm.native_state_mut::<SolidBrushState>(this)?.color = color;
    Ok(Value::Void)
}

fn blob_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("Invalid argument count"));
    }
    if matches!(args[0], Value::Object(_) | Value::String(_)) {
        return Err(TjsThrow::error("Invalid parameter"));
    }
    let size = tjs2::ops::to_integer(&args[0]);
    if size < 0 {
        return Err(TjsThrow::error("invalid blob size"));
    }
    let size = size as usize;
    if size > (1usize << 30) {
        return Err(TjsThrow::error("blob too large"));
    }
    let st = vm.native_state_mut::<BlobState>(this)?;
    st.mem = BlobMem::Owned(vec![0u8; size]);
    Ok(Value::Void)
}

fn blob_pointer(st: &BlobState) -> usize {
    match &st.mem {
        BlobMem::Owned(v) => {
            if v.is_empty() {
                0
            } else {
                v.as_ptr() as usize
            }
        }
        BlobMem::Raw(p) => *p,
    }
}

fn blob_get_byte(st: &BlobState, ofs: i64) -> u8 {
    if ofs < 0 {
        return 0;
    }
    let ofs = ofs as usize;
    match &st.mem {
        BlobMem::Owned(v) => v.get(ofs).copied().unwrap_or(0),
        BlobMem::Raw(p) => {
            if *p == 0 {
                0
            } else {
                unsafe { *((*p as *const u8).add(ofs)) }
            }
        }
    }
}

fn blob_set_byte(st: &mut BlobState, ofs: i64, v: u8) {
    if ofs < 0 {
        return;
    }
    let ofs = ofs as usize;
    match &mut st.mem {
        BlobMem::Owned(buf) => {
            if let Some(slot) = buf.get_mut(ofs) {
                *slot = v;
            }
        }
        BlobMem::Raw(p) => {
            if *p != 0 {
                unsafe {
                    *((*p as *mut u8).add(ofs)) = v;
                }
            }
        }
    }
}

fn blob_get_word(st: &BlobState, ofs: i64) -> u16 {
    (blob_get_byte(st, ofs) as u16) | ((blob_get_byte(st, ofs + 1) as u16) << 8)
}

fn blob_get_dword(st: &BlobState, ofs: i64) -> u32 {
    (blob_get_word(st, ofs) as u32) | ((blob_get_word(st, ofs + 2) as u32) << 16)
}

fn blob_get_dword_long(st: &BlobState, ofs: i64) -> i64 {
    let lo = blob_get_dword(st, ofs) as u64;
    let hi = blob_get_dword(st, ofs + 4) as u64;
    (lo | (hi << 32)) as i64
}

fn blob_set_word(st: &mut BlobState, ofs: i64, v: u16) {
    blob_set_byte(st, ofs, v as u8);
    blob_set_byte(st, ofs + 1, (v >> 8) as u8);
}

fn blob_set_dword(st: &mut BlobState, ofs: i64, v: u32) {
    blob_set_word(st, ofs, v as u16);
    blob_set_word(st, ofs + 2, (v >> 16) as u16);
}

fn blob_set_dword_long(st: &mut BlobState, ofs: i64, v: i64) {
    blob_set_dword(st, ofs, v as u32);
    blob_set_dword(st, ofs + 4, (v as u64 >> 32) as u32);
}

fn blob_get_pointer(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<BlobState>(this)?;
    Ok(Value::Integer(blob_pointer(st) as i64))
}
fn blob_get_byte_m(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let ofs = arg_int(args, 0, 0);
    Ok(Value::Integer(blob_get_byte(vm.native_state::<BlobState>(this)?, ofs) as i64))
}
fn blob_get_word_m(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let ofs = arg_int(args, 0, 0);
    Ok(Value::Integer(blob_get_word(vm.native_state::<BlobState>(this)?, ofs) as i64))
}
fn blob_get_dword_m(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let ofs = arg_int(args, 0, 0);
    Ok(Value::Integer(blob_get_dword(vm.native_state::<BlobState>(this)?, ofs) as i64))
}
fn blob_get_dword_long_m(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let ofs = arg_int(args, 0, 0);
    Ok(Value::Integer(blob_get_dword_long(vm.native_state::<BlobState>(this)?, ofs)))
}
fn blob_get_text(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let ofs = arg_int(args, 0, 0);
    let ptr = blob_get_dword_long(vm.native_state::<BlobState>(this)?, ofs) as usize;
    if ptr == 0 {
        return Ok(Value::string(""));
    }
    let mut units = Vec::new();
    unsafe {
        let p = ptr as *const u16;
        for i in 0..65536usize {
            let u = *p.add(i);
            if u == 0 {
                break;
            }
            units.push(u);
        }
    }
    Ok(Value::string(String::from_utf16_lossy(&units)))
}
fn blob_set_byte_m(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let ofs = arg_int(args, 0, 0);
    let v = arg_int(args, 1, 0) as u8;
    blob_set_byte(vm.native_state_mut::<BlobState>(this)?, ofs, v);
    Ok(Value::Void)
}
fn blob_set_word_m(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let ofs = arg_int(args, 0, 0);
    let v = arg_int(args, 1, 0) as u16;
    blob_set_word(vm.native_state_mut::<BlobState>(this)?, ofs, v);
    Ok(Value::Void)
}
fn blob_set_dword_m(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let ofs = arg_int(args, 0, 0);
    let v = arg_int(args, 1, 0) as u32;
    blob_set_dword(vm.native_state_mut::<BlobState>(this)?, ofs, v);
    Ok(Value::Void)
}
fn blob_set_dword_long_m(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let ofs = arg_int(args, 0, 0);
    let v = arg_int(args, 1, 0);
    blob_set_dword_long(vm.native_state_mut::<BlobState>(this)?, ofs, v);
    Ok(Value::Void)
}
fn blob_set_text(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let ofs = arg_int(args, 0, 0);
    let text = arg_string(args, 1);
    let ptr = keep_wide(&text) as i64;
    blob_set_dword_long(vm.native_state_mut::<BlobState>(this)?, ofs, ptr);
    Ok(Value::Void)
}
fn blob_refer_pointer(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let p = arg_int(args, 0, 0).max(0) as usize;
    let id = vm.new_native_instance(
        &WIN32_BLOB_CLASS,
        Box::new(BlobState {
            mem: BlobMem::Raw(p),
        }),
    )?;
    Ok(Value::Object(id))
}

// ---------------------------------------------------------------------------
// Native class definitions
// ---------------------------------------------------------------------------

native_class! {
    class Win32Dialog: WIN32_DIALOG_CLASS {
        name: "WIN32Dialog";
        state: Win32DialogState;
        construct: dialog_construct;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
                        (getter "BUTTON" => c_BUTTON),
            (getter "EDIT" => c_EDIT),
            (getter "STATIC" => c_STATIC),
            (getter "LISTBOX" => c_LISTBOX),
            (getter "SCROLLBAR" => c_SCROLLBAR),
            (getter "COMBOBOX" => c_COMBOBOX),
            (getter "TCM_GETITEM" => c_TCM_GETITEM),
            (getter "TCM_SETITEM" => c_TCM_SETITEM),
            (getter "TCM_INSERTITEM" => c_TCM_INSERTITEM),
            (getter "BLACK_BRUSH" => c_BLACK_BRUSH),
            (getter "BM_CLICK" => c_BM_CLICK),
            (getter "BM_GETCHECK" => c_BM_GETCHECK),
            (getter "BM_GETIMAGE" => c_BM_GETIMAGE),
            (getter "BM_GETSTATE" => c_BM_GETSTATE),
            (getter "BM_SETCHECK" => c_BM_SETCHECK),
            (getter "BM_SETDONTCLICK" => c_BM_SETDONTCLICK),
            (getter "BM_SETIMAGE" => c_BM_SETIMAGE),
            (getter "BM_SETSTATE" => c_BM_SETSTATE),
            (getter "BM_SETSTYLE" => c_BM_SETSTYLE),
            (getter "BN_CLICKED" => c_BN_CLICKED),
            (getter "BN_DBLCLK" => c_BN_DBLCLK),
            (getter "BN_DISABLE" => c_BN_DISABLE),
            (getter "BN_DOUBLECLICKED" => c_BN_DOUBLECLICKED),
            (getter "BN_HILITE" => c_BN_HILITE),
            (getter "BN_KILLFOCUS" => c_BN_KILLFOCUS),
            (getter "BN_PAINT" => c_BN_PAINT),
            (getter "BN_PUSHED" => c_BN_PUSHED),
            (getter "BN_SETFOCUS" => c_BN_SETFOCUS),
            (getter "BN_UNHILITE" => c_BN_UNHILITE),
            (getter "BN_UNPUSHED" => c_BN_UNPUSHED),
            (getter "BST_CHECKED" => c_BST_CHECKED),
            (getter "BST_FOCUS" => c_BST_FOCUS),
            (getter "BST_INDETERMINATE" => c_BST_INDETERMINATE),
            (getter "BST_PUSHED" => c_BST_PUSHED),
            (getter "BST_UNCHECKED" => c_BST_UNCHECKED),
            (getter "BS_3STATE" => c_BS_3STATE),
            (getter "BS_AUTO3STATE" => c_BS_AUTO3STATE),
            (getter "BS_AUTOCHECKBOX" => c_BS_AUTOCHECKBOX),
            (getter "BS_AUTORADIOBUTTON" => c_BS_AUTORADIOBUTTON),
            (getter "BS_BITMAP" => c_BS_BITMAP),
            (getter "BS_BOTTOM" => c_BS_BOTTOM),
            (getter "BS_CENTER" => c_BS_CENTER),
            (getter "BS_CHECKBOX" => c_BS_CHECKBOX),
            (getter "BS_DEFPUSHBUTTON" => c_BS_DEFPUSHBUTTON),
            (getter "BS_FLAT" => c_BS_FLAT),
            (getter "BS_GROUPBOX" => c_BS_GROUPBOX),
            (getter "BS_ICON" => c_BS_ICON),
            (getter "BS_LEFT" => c_BS_LEFT),
            (getter "BS_LEFTTEXT" => c_BS_LEFTTEXT),
            (getter "BS_MULTILINE" => c_BS_MULTILINE),
            (getter "BS_NOTIFY" => c_BS_NOTIFY),
            (getter "BS_OWNERDRAW" => c_BS_OWNERDRAW),
            (getter "BS_PUSHBOX" => c_BS_PUSHBOX),
            (getter "BS_PUSHBUTTON" => c_BS_PUSHBUTTON),
            (getter "BS_PUSHLIKE" => c_BS_PUSHLIKE),
            (getter "BS_RADIOBUTTON" => c_BS_RADIOBUTTON),
            (getter "BS_RIGHT" => c_BS_RIGHT),
            (getter "BS_RIGHTBUTTON" => c_BS_RIGHTBUTTON),
            (getter "BS_TEXT" => c_BS_TEXT),
            (getter "BS_TOP" => c_BS_TOP),
            (getter "BS_TYPEMASK" => c_BS_TYPEMASK),
            (getter "BS_USERBUTTON" => c_BS_USERBUTTON),
            (getter "BS_VCENTER" => c_BS_VCENTER),
            (getter "CBN_CLOSEUP" => c_CBN_CLOSEUP),
            (getter "CBN_DBLCLK" => c_CBN_DBLCLK),
            (getter "CBN_DROPDOWN" => c_CBN_DROPDOWN),
            (getter "CBN_EDITCHANGE" => c_CBN_EDITCHANGE),
            (getter "CBN_EDITUPDATE" => c_CBN_EDITUPDATE),
            (getter "CBN_ERRSPACE" => c_CBN_ERRSPACE),
            (getter "CBN_KILLFOCUS" => c_CBN_KILLFOCUS),
            (getter "CBN_SELCHANGE" => c_CBN_SELCHANGE),
            (getter "CBN_SELENDCANCEL" => c_CBN_SELENDCANCEL),
            (getter "CBN_SELENDOK" => c_CBN_SELENDOK),
            (getter "CBN_SETFOCUS" => c_CBN_SETFOCUS),
            (getter "CBS_AUTOHSCROLL" => c_CBS_AUTOHSCROLL),
            (getter "CBS_DISABLENOSCROLL" => c_CBS_DISABLENOSCROLL),
            (getter "CBS_DROPDOWN" => c_CBS_DROPDOWN),
            (getter "CBS_DROPDOWNLIST" => c_CBS_DROPDOWNLIST),
            (getter "CBS_HASSTRINGS" => c_CBS_HASSTRINGS),
            (getter "CBS_LOWERCASE" => c_CBS_LOWERCASE),
            (getter "CBS_NOINTEGRALHEIGHT" => c_CBS_NOINTEGRALHEIGHT),
            (getter "CBS_OEMCONVERT" => c_CBS_OEMCONVERT),
            (getter "CBS_OWNERDRAWFIXED" => c_CBS_OWNERDRAWFIXED),
            (getter "CBS_OWNERDRAWVARIABLE" => c_CBS_OWNERDRAWVARIABLE),
            (getter "CBS_SIMPLE" => c_CBS_SIMPLE),
            (getter "CBS_SORT" => c_CBS_SORT),
            (getter "CBS_UPPERCASE" => c_CBS_UPPERCASE),
            (getter "CB_ADDSTRING" => c_CB_ADDSTRING),
            (getter "CB_DELETESTRING" => c_CB_DELETESTRING),
            (getter "CB_DIR" => c_CB_DIR),
            (getter "CB_ERR" => c_CB_ERR),
            (getter "CB_ERRSPACE" => c_CB_ERRSPACE),
            (getter "CB_FINDSTRING" => c_CB_FINDSTRING),
            (getter "CB_FINDSTRINGEXACT" => c_CB_FINDSTRINGEXACT),
            (getter "CB_GETCOMBOBOXINFO" => c_CB_GETCOMBOBOXINFO),
            (getter "CB_GETCOUNT" => c_CB_GETCOUNT),
            (getter "CB_GETCURSEL" => c_CB_GETCURSEL),
            (getter "CB_GETDROPPEDCONTROLRECT" => c_CB_GETDROPPEDCONTROLRECT),
            (getter "CB_GETDROPPEDSTATE" => c_CB_GETDROPPEDSTATE),
            (getter "CB_GETDROPPEDWIDTH" => c_CB_GETDROPPEDWIDTH),
            (getter "CB_GETEDITSEL" => c_CB_GETEDITSEL),
            (getter "CB_GETEXTENDEDUI" => c_CB_GETEXTENDEDUI),
            (getter "CB_GETHORIZONTALEXTENT" => c_CB_GETHORIZONTALEXTENT),
            (getter "CB_GETITEMDATA" => c_CB_GETITEMDATA),
            (getter "CB_GETITEMHEIGHT" => c_CB_GETITEMHEIGHT),
            (getter "CB_GETLBTEXT" => c_CB_GETLBTEXT),
            (getter "CB_GETLBTEXTLEN" => c_CB_GETLBTEXTLEN),
            (getter "CB_GETLOCALE" => c_CB_GETLOCALE),
            (getter "CB_GETTOPINDEX" => c_CB_GETTOPINDEX),
            (getter "CB_INITSTORAGE" => c_CB_INITSTORAGE),
            (getter "CB_INSERTSTRING" => c_CB_INSERTSTRING),
            (getter "CB_LIMITTEXT" => c_CB_LIMITTEXT),
            (getter "CB_MSGMAX" => c_CB_MSGMAX),
            (getter "CB_MULTIPLEADDSTRING" => c_CB_MULTIPLEADDSTRING),
            (getter "CB_OKAY" => c_CB_OKAY),
            (getter "CB_RESETCONTENT" => c_CB_RESETCONTENT),
            (getter "CB_SELECTSTRING" => c_CB_SELECTSTRING),
            (getter "CB_SETCURSEL" => c_CB_SETCURSEL),
            (getter "CB_SETDROPPEDWIDTH" => c_CB_SETDROPPEDWIDTH),
            (getter "CB_SETEDITSEL" => c_CB_SETEDITSEL),
            (getter "CB_SETEXTENDEDUI" => c_CB_SETEXTENDEDUI),
            (getter "CB_SETHORIZONTALEXTENT" => c_CB_SETHORIZONTALEXTENT),
            (getter "CB_SETITEMDATA" => c_CB_SETITEMDATA),
            (getter "CB_SETITEMHEIGHT" => c_CB_SETITEMHEIGHT),
            (getter "CB_SETLOCALE" => c_CB_SETLOCALE),
            (getter "CB_SETTOPINDEX" => c_CB_SETTOPINDEX),
            (getter "CB_SHOWDROPDOWN" => c_CB_SHOWDROPDOWN),
            (getter "DC_HASDEFID" => c_DC_HASDEFID),
            (getter "DLGC_BUTTON" => c_DLGC_BUTTON),
            (getter "DLGC_DEFPUSHBUTTON" => c_DLGC_DEFPUSHBUTTON),
            (getter "DLGC_HASSETSEL" => c_DLGC_HASSETSEL),
            (getter "DLGC_RADIOBUTTON" => c_DLGC_RADIOBUTTON),
            (getter "DLGC_STATIC" => c_DLGC_STATIC),
            (getter "DLGC_UNDEFPUSHBUTTON" => c_DLGC_UNDEFPUSHBUTTON),
            (getter "DLGC_WANTALLKEYS" => c_DLGC_WANTALLKEYS),
            (getter "DLGC_WANTARROWS" => c_DLGC_WANTARROWS),
            (getter "DLGC_WANTCHARS" => c_DLGC_WANTCHARS),
            (getter "DLGC_WANTMESSAGE" => c_DLGC_WANTMESSAGE),
            (getter "DLGC_WANTTAB" => c_DLGC_WANTTAB),
            (getter "DM_GETDEFID" => c_DM_GETDEFID),
            (getter "DM_REPOSITION" => c_DM_REPOSITION),
            (getter "DM_SETDEFID" => c_DM_SETDEFID),
            (getter "DS_3DLOOK" => c_DS_3DLOOK),
            (getter "DS_ABSALIGN" => c_DS_ABSALIGN),
            (getter "DS_CENTER" => c_DS_CENTER),
            (getter "DS_CENTERMOUSE" => c_DS_CENTERMOUSE),
            (getter "DS_CONTEXTHELP" => c_DS_CONTEXTHELP),
            (getter "DS_CONTROL" => c_DS_CONTROL),
            (getter "DS_FIXEDSYS" => c_DS_FIXEDSYS),
            (getter "DS_LOCALEDIT" => c_DS_LOCALEDIT),
            (getter "DS_MODALFRAME" => c_DS_MODALFRAME),
            (getter "DS_NOFAILCREATE" => c_DS_NOFAILCREATE),
            (getter "DS_NOIDLEMSG" => c_DS_NOIDLEMSG),
            (getter "DS_SETFONT" => c_DS_SETFONT),
            (getter "DS_SETFOREGROUND" => c_DS_SETFOREGROUND),
            (getter "DS_SHELLFONT" => c_DS_SHELLFONT),
            (getter "DS_SYSMODAL" => c_DS_SYSMODAL),
            (getter "DS_USEPIXELS" => c_DS_USEPIXELS),
            (getter "DWLP_DLGPROC" => c_DWLP_DLGPROC),
            (getter "DWLP_MSGRESULT" => c_DWLP_MSGRESULT),
            (getter "DWLP_USER" => c_DWLP_USER),
            (getter "EC_LEFTMARGIN" => c_EC_LEFTMARGIN),
            (getter "EC_RIGHTMARGIN" => c_EC_RIGHTMARGIN),
            (getter "EC_USEFONTINFO" => c_EC_USEFONTINFO),
            (getter "EIMES_CANCELCOMPSTRINFOCUS" => c_EIMES_CANCELCOMPSTRINFOCUS),
            (getter "EIMES_COMPLETECOMPSTRKILLFOCUS" => c_EIMES_COMPLETECOMPSTRKILLFOCUS),
            (getter "EIMES_GETCOMPSTRATONCE" => c_EIMES_GETCOMPSTRATONCE),
            (getter "EMSIS_COMPOSITIONSTRING" => c_EMSIS_COMPOSITIONSTRING),
            (getter "EM_CANUNDO" => c_EM_CANUNDO),
            (getter "EM_CHARFROMPOS" => c_EM_CHARFROMPOS),
            (getter "EM_EMPTYUNDOBUFFER" => c_EM_EMPTYUNDOBUFFER),
            (getter "EM_FMTLINES" => c_EM_FMTLINES),
            (getter "EM_GETFIRSTVISIBLELINE" => c_EM_GETFIRSTVISIBLELINE),
            (getter "EM_GETHANDLE" => c_EM_GETHANDLE),
            (getter "EM_GETIMESTATUS" => c_EM_GETIMESTATUS),
            (getter "EM_GETLIMITTEXT" => c_EM_GETLIMITTEXT),
            (getter "EM_GETLINE" => c_EM_GETLINE),
            (getter "EM_GETLINECOUNT" => c_EM_GETLINECOUNT),
            (getter "EM_GETMARGINS" => c_EM_GETMARGINS),
            (getter "EM_GETMODIFY" => c_EM_GETMODIFY),
            (getter "EM_GETPASSWORDCHAR" => c_EM_GETPASSWORDCHAR),
            (getter "EM_GETRECT" => c_EM_GETRECT),
            (getter "EM_GETSEL" => c_EM_GETSEL),
            (getter "EM_GETTHUMB" => c_EM_GETTHUMB),
            (getter "EM_GETWORDBREAKPROC" => c_EM_GETWORDBREAKPROC),
            (getter "EM_LIMITTEXT" => c_EM_LIMITTEXT),
            (getter "EM_LINEFROMCHAR" => c_EM_LINEFROMCHAR),
            (getter "EM_LINEINDEX" => c_EM_LINEINDEX),
            (getter "EM_LINELENGTH" => c_EM_LINELENGTH),
            (getter "EM_LINESCROLL" => c_EM_LINESCROLL),
            (getter "EM_POSFROMCHAR" => c_EM_POSFROMCHAR),
            (getter "EM_REPLACESEL" => c_EM_REPLACESEL),
            (getter "EM_SCROLL" => c_EM_SCROLL),
            (getter "EM_SCROLLCARET" => c_EM_SCROLLCARET),
            (getter "EM_SETHANDLE" => c_EM_SETHANDLE),
            (getter "EM_SETIMESTATUS" => c_EM_SETIMESTATUS),
            (getter "EM_SETLIMITTEXT" => c_EM_SETLIMITTEXT),
            (getter "EM_SETMARGINS" => c_EM_SETMARGINS),
            (getter "EM_SETMODIFY" => c_EM_SETMODIFY),
            (getter "EM_SETPASSWORDCHAR" => c_EM_SETPASSWORDCHAR),
            (getter "EM_SETREADONLY" => c_EM_SETREADONLY),
            (getter "EM_SETRECT" => c_EM_SETRECT),
            (getter "EM_SETRECTNP" => c_EM_SETRECTNP),
            (getter "EM_SETSEL" => c_EM_SETSEL),
            (getter "EM_SETTABSTOPS" => c_EM_SETTABSTOPS),
            (getter "EM_SETWORDBREAKPROC" => c_EM_SETWORDBREAKPROC),
            (getter "EM_UNDO" => c_EM_UNDO),
            (getter "EN_ALIGN_LTR_EC" => c_EN_ALIGN_LTR_EC),
            (getter "EN_ALIGN_RTL_EC" => c_EN_ALIGN_RTL_EC),
            (getter "EN_CHANGE" => c_EN_CHANGE),
            (getter "EN_ERRSPACE" => c_EN_ERRSPACE),
            (getter "EN_HSCROLL" => c_EN_HSCROLL),
            (getter "EN_KILLFOCUS" => c_EN_KILLFOCUS),
            (getter "EN_MAXTEXT" => c_EN_MAXTEXT),
            (getter "EN_SETFOCUS" => c_EN_SETFOCUS),
            (getter "EN_UPDATE" => c_EN_UPDATE),
            (getter "EN_VSCROLL" => c_EN_VSCROLL),
            (getter "ES_AUTOHSCROLL" => c_ES_AUTOHSCROLL),
            (getter "ES_AUTOVSCROLL" => c_ES_AUTOVSCROLL),
            (getter "ES_CENTER" => c_ES_CENTER),
            (getter "ES_LEFT" => c_ES_LEFT),
            (getter "ES_LOWERCASE" => c_ES_LOWERCASE),
            (getter "ES_MULTILINE" => c_ES_MULTILINE),
            (getter "ES_NOHIDESEL" => c_ES_NOHIDESEL),
            (getter "ES_NUMBER" => c_ES_NUMBER),
            (getter "ES_OEMCONVERT" => c_ES_OEMCONVERT),
            (getter "ES_PASSWORD" => c_ES_PASSWORD),
            (getter "ES_READONLY" => c_ES_READONLY),
            (getter "ES_RIGHT" => c_ES_RIGHT),
            (getter "ES_UPPERCASE" => c_ES_UPPERCASE),
            (getter "ES_WANTRETURN" => c_ES_WANTRETURN),
            (getter "FW_BOLD" => c_FW_BOLD),
            (getter "FW_DONTCARE" => c_FW_DONTCARE),
            (getter "FW_EXTRABOLD" => c_FW_EXTRABOLD),
            (getter "FW_EXTRALIGHT" => c_FW_EXTRALIGHT),
            (getter "FW_HEAVY" => c_FW_HEAVY),
            (getter "FW_LIGHT" => c_FW_LIGHT),
            (getter "FW_MEDIUM" => c_FW_MEDIUM),
            (getter "FW_NORMAL" => c_FW_NORMAL),
            (getter "FW_SEMIBOLD" => c_FW_SEMIBOLD),
            (getter "FW_THIN" => c_FW_THIN),
            (getter "GWLP_HINSTANCE" => c_GWLP_HINSTANCE),
            (getter "GWLP_HWNDPARENT" => c_GWLP_HWNDPARENT),
            (getter "GWLP_USERDATA" => c_GWLP_USERDATA),
            (getter "GWLP_WNDPROC" => c_GWLP_WNDPROC),
            (getter "GWL_EXSTYLE" => c_GWL_EXSTYLE),
            (getter "GWL_ID" => c_GWL_ID),
            (getter "GWL_STYLE" => c_GWL_STYLE),
            (getter "HOLLOW_BRUSH" => c_HOLLOW_BRUSH),
            (getter "ICC_ANIMATE_CLASS" => c_ICC_ANIMATE_CLASS),
            (getter "ICC_BAR_CLASSES" => c_ICC_BAR_CLASSES),
            (getter "ICC_COOL_CLASSES" => c_ICC_COOL_CLASSES),
            (getter "ICC_DATE_CLASSES" => c_ICC_DATE_CLASSES),
            (getter "ICC_HOTKEY_CLASS" => c_ICC_HOTKEY_CLASS),
            (getter "ICC_INTERNET_CLASSES" => c_ICC_INTERNET_CLASSES),
            (getter "ICC_LINK_CLASS" => c_ICC_LINK_CLASS),
            (getter "ICC_LISTVIEW_CLASSES" => c_ICC_LISTVIEW_CLASSES),
            (getter "ICC_NATIVEFNTCTL_CLASS" => c_ICC_NATIVEFNTCTL_CLASS),
            (getter "ICC_PAGESCROLLER_CLASS" => c_ICC_PAGESCROLLER_CLASS),
            (getter "ICC_PROGRESS_CLASS" => c_ICC_PROGRESS_CLASS),
            (getter "ICC_STANDARD_CLASSES" => c_ICC_STANDARD_CLASSES),
            (getter "ICC_TAB_CLASSES" => c_ICC_TAB_CLASSES),
            (getter "ICC_TREEVIEW_CLASSES" => c_ICC_TREEVIEW_CLASSES),
            (getter "ICC_UPDOWN_CLASS" => c_ICC_UPDOWN_CLASS),
            (getter "ICC_USEREX_CLASSES" => c_ICC_USEREX_CLASSES),
            (getter "ICC_WIN95_CLASSES" => c_ICC_WIN95_CLASSES),
            (getter "IDABORT" => c_IDABORT),
            (getter "IDCANCEL" => c_IDCANCEL),
            (getter "IDCLOSE" => c_IDCLOSE),
            (getter "IDCONTINUE" => c_IDCONTINUE),
            (getter "IDHELP" => c_IDHELP),
            (getter "IDIGNORE" => c_IDIGNORE),
            (getter "IDNO" => c_IDNO),
            (getter "IDOK" => c_IDOK),
            (getter "IDRETRY" => c_IDRETRY),
            (getter "IDTIMEOUT" => c_IDTIMEOUT),
            (getter "IDTRYAGAIN" => c_IDTRYAGAIN),
            (getter "IDYES" => c_IDYES),
            (getter "ID_PSREBOOTSYSTEM" => c_ID_PSREBOOTSYSTEM),
            (getter "ID_PSRESTARTWINDOWS" => c_ID_PSRESTARTWINDOWS),
            (getter "LBN_DBLCLK" => c_LBN_DBLCLK),
            (getter "LBN_ERRSPACE" => c_LBN_ERRSPACE),
            (getter "LBN_KILLFOCUS" => c_LBN_KILLFOCUS),
            (getter "LBN_SELCANCEL" => c_LBN_SELCANCEL),
            (getter "LBN_SELCHANGE" => c_LBN_SELCHANGE),
            (getter "LBN_SETFOCUS" => c_LBN_SETFOCUS),
            (getter "LBS_COMBOBOX" => c_LBS_COMBOBOX),
            (getter "LBS_DISABLENOSCROLL" => c_LBS_DISABLENOSCROLL),
            (getter "LBS_EXTENDEDSEL" => c_LBS_EXTENDEDSEL),
            (getter "LBS_HASSTRINGS" => c_LBS_HASSTRINGS),
            (getter "LBS_MULTICOLUMN" => c_LBS_MULTICOLUMN),
            (getter "LBS_MULTIPLESEL" => c_LBS_MULTIPLESEL),
            (getter "LBS_NODATA" => c_LBS_NODATA),
            (getter "LBS_NOINTEGRALHEIGHT" => c_LBS_NOINTEGRALHEIGHT),
            (getter "LBS_NOREDRAW" => c_LBS_NOREDRAW),
            (getter "LBS_NOSEL" => c_LBS_NOSEL),
            (getter "LBS_NOTIFY" => c_LBS_NOTIFY),
            (getter "LBS_OWNERDRAWFIXED" => c_LBS_OWNERDRAWFIXED),
            (getter "LBS_OWNERDRAWVARIABLE" => c_LBS_OWNERDRAWVARIABLE),
            (getter "LBS_SORT" => c_LBS_SORT),
            (getter "LBS_STANDARD" => c_LBS_STANDARD),
            (getter "LBS_USETABSTOPS" => c_LBS_USETABSTOPS),
            (getter "LBS_WANTKEYBOARDINPUT" => c_LBS_WANTKEYBOARDINPUT),
            (getter "LB_ADDFILE" => c_LB_ADDFILE),
            (getter "LB_ADDSTRING" => c_LB_ADDSTRING),
            (getter "LB_CTLCODE" => c_LB_CTLCODE),
            (getter "LB_DELETESTRING" => c_LB_DELETESTRING),
            (getter "LB_DIR" => c_LB_DIR),
            (getter "LB_ERR" => c_LB_ERR),
            (getter "LB_ERRSPACE" => c_LB_ERRSPACE),
            (getter "LB_FINDSTRING" => c_LB_FINDSTRING),
            (getter "LB_FINDSTRINGEXACT" => c_LB_FINDSTRINGEXACT),
            (getter "LB_GETANCHORINDEX" => c_LB_GETANCHORINDEX),
            (getter "LB_GETCARETINDEX" => c_LB_GETCARETINDEX),
            (getter "LB_GETCOUNT" => c_LB_GETCOUNT),
            (getter "LB_GETCURSEL" => c_LB_GETCURSEL),
            (getter "LB_GETHORIZONTALEXTENT" => c_LB_GETHORIZONTALEXTENT),
            (getter "LB_GETITEMDATA" => c_LB_GETITEMDATA),
            (getter "LB_GETITEMHEIGHT" => c_LB_GETITEMHEIGHT),
            (getter "LB_GETITEMRECT" => c_LB_GETITEMRECT),
            (getter "LB_GETLISTBOXINFO" => c_LB_GETLISTBOXINFO),
            (getter "LB_GETLOCALE" => c_LB_GETLOCALE),
            (getter "LB_GETSEL" => c_LB_GETSEL),
            (getter "LB_GETSELCOUNT" => c_LB_GETSELCOUNT),
            (getter "LB_GETSELITEMS" => c_LB_GETSELITEMS),
            (getter "LB_GETTEXT" => c_LB_GETTEXT),
            (getter "LB_GETTEXTLEN" => c_LB_GETTEXTLEN),
            (getter "LB_GETTOPINDEX" => c_LB_GETTOPINDEX),
            (getter "LB_INITSTORAGE" => c_LB_INITSTORAGE),
            (getter "LB_INSERTSTRING" => c_LB_INSERTSTRING),
            (getter "LB_ITEMFROMPOINT" => c_LB_ITEMFROMPOINT),
            (getter "LB_MSGMAX" => c_LB_MSGMAX),
            (getter "LB_MULTIPLEADDSTRING" => c_LB_MULTIPLEADDSTRING),
            (getter "LB_OKAY" => c_LB_OKAY),
            (getter "LB_RESETCONTENT" => c_LB_RESETCONTENT),
            (getter "LB_SELECTSTRING" => c_LB_SELECTSTRING),
            (getter "LB_SELITEMRANGE" => c_LB_SELITEMRANGE),
            (getter "LB_SELITEMRANGEEX" => c_LB_SELITEMRANGEEX),
            (getter "LB_SETANCHORINDEX" => c_LB_SETANCHORINDEX),
            (getter "LB_SETCARETINDEX" => c_LB_SETCARETINDEX),
            (getter "LB_SETCOLUMNWIDTH" => c_LB_SETCOLUMNWIDTH),
            (getter "LB_SETCOUNT" => c_LB_SETCOUNT),
            (getter "LB_SETCURSEL" => c_LB_SETCURSEL),
            (getter "LB_SETHORIZONTALEXTENT" => c_LB_SETHORIZONTALEXTENT),
            (getter "LB_SETITEMDATA" => c_LB_SETITEMDATA),
            (getter "LB_SETITEMHEIGHT" => c_LB_SETITEMHEIGHT),
            (getter "LB_SETLOCALE" => c_LB_SETLOCALE),
            (getter "LB_SETSEL" => c_LB_SETSEL),
            (getter "LB_SETTABSTOPS" => c_LB_SETTABSTOPS),
            (getter "LB_SETTOPINDEX" => c_LB_SETTOPINDEX),
            (getter "LVM_APPROXIMATEVIEWRECT" => c_LVM_APPROXIMATEVIEWRECT),
            (getter "LVM_ARRANGE" => c_LVM_ARRANGE),
            (getter "LVM_CANCELEDITLABEL" => c_LVM_CANCELEDITLABEL),
            (getter "LVM_CREATEDRAGIMAGE" => c_LVM_CREATEDRAGIMAGE),
            (getter "LVM_DELETEALLITEMS" => c_LVM_DELETEALLITEMS),
            (getter "LVM_DELETECOLUMN" => c_LVM_DELETECOLUMN),
            (getter "LVM_DELETEITEM" => c_LVM_DELETEITEM),
            (getter "LVM_EDITLABEL" => c_LVM_EDITLABEL),
            (getter "LVM_EDITLABELA" => c_LVM_EDITLABELA),
            (getter "LVM_EDITLABELW" => c_LVM_EDITLABELW),
            (getter "LVM_ENABLEGROUPVIEW" => c_LVM_ENABLEGROUPVIEW),
            (getter "LVM_ENSUREVISIBLE" => c_LVM_ENSUREVISIBLE),
            (getter "LVM_FINDITEMA" => c_LVM_FINDITEMA),
            (getter "LVM_FINDITEMW" => c_LVM_FINDITEMW),
            (getter "LVM_FIRST" => c_LVM_FIRST),
            (getter "LVM_GETBKCOLOR" => c_LVM_GETBKCOLOR),
            (getter "LVM_GETBKIMAGE" => c_LVM_GETBKIMAGE),
            (getter "LVM_GETBKIMAGEA" => c_LVM_GETBKIMAGEA),
            (getter "LVM_GETBKIMAGEW" => c_LVM_GETBKIMAGEW),
            (getter "LVM_GETCALLBACKMASK" => c_LVM_GETCALLBACKMASK),
            (getter "LVM_GETCOLUMNA" => c_LVM_GETCOLUMNA),
            (getter "LVM_GETCOLUMNORDERARRAY" => c_LVM_GETCOLUMNORDERARRAY),
            (getter "LVM_GETCOLUMNW" => c_LVM_GETCOLUMNW),
            (getter "LVM_GETCOLUMNWIDTH" => c_LVM_GETCOLUMNWIDTH),
            (getter "LVM_GETCOUNTPERPAGE" => c_LVM_GETCOUNTPERPAGE),
            (getter "LVM_GETEDITCONTROL" => c_LVM_GETEDITCONTROL),
            (getter "LVM_GETEMPTYTEXT" => c_LVM_GETEMPTYTEXT),
            (getter "LVM_GETEXTENDEDLISTVIEWSTYLE" => c_LVM_GETEXTENDEDLISTVIEWSTYLE),
            (getter "LVM_GETFOCUSEDGROUP" => c_LVM_GETFOCUSEDGROUP),
            (getter "LVM_GETFOOTERINFO" => c_LVM_GETFOOTERINFO),
            (getter "LVM_GETFOOTERITEM" => c_LVM_GETFOOTERITEM),
            (getter "LVM_GETFOOTERITEMRECT" => c_LVM_GETFOOTERITEMRECT),
            (getter "LVM_GETFOOTERRECT" => c_LVM_GETFOOTERRECT),
            (getter "LVM_GETGROUPCOUNT" => c_LVM_GETGROUPCOUNT),
            (getter "LVM_GETGROUPINFO" => c_LVM_GETGROUPINFO),
            (getter "LVM_GETGROUPINFOBYINDEX" => c_LVM_GETGROUPINFOBYINDEX),
            (getter "LVM_GETGROUPMETRICS" => c_LVM_GETGROUPMETRICS),
            (getter "LVM_GETGROUPRECT" => c_LVM_GETGROUPRECT),
            (getter "LVM_GETGROUPSTATE" => c_LVM_GETGROUPSTATE),
            (getter "LVM_GETHEADER" => c_LVM_GETHEADER),
            (getter "LVM_GETHOTCURSOR" => c_LVM_GETHOTCURSOR),
            (getter "LVM_GETHOTITEM" => c_LVM_GETHOTITEM),
            (getter "LVM_GETHOVERTIME" => c_LVM_GETHOVERTIME),
            (getter "LVM_GETIMAGELIST" => c_LVM_GETIMAGELIST),
            (getter "LVM_GETINSERTMARK" => c_LVM_GETINSERTMARK),
            (getter "LVM_GETINSERTMARKCOLOR" => c_LVM_GETINSERTMARKCOLOR),
            (getter "LVM_GETINSERTMARKRECT" => c_LVM_GETINSERTMARKRECT),
            (getter "LVM_GETISEARCHSTRING" => c_LVM_GETISEARCHSTRING),
            (getter "LVM_GETISEARCHSTRINGA" => c_LVM_GETISEARCHSTRINGA),
            (getter "LVM_GETISEARCHSTRINGW" => c_LVM_GETISEARCHSTRINGW),
            (getter "LVM_GETITEM" => c_LVM_GETITEM),
            (getter "LVM_GETITEMA" => c_LVM_GETITEMA),
            (getter "LVM_GETITEMCOUNT" => c_LVM_GETITEMCOUNT),
            (getter "LVM_GETITEMINDEXRECT" => c_LVM_GETITEMINDEXRECT),
            (getter "LVM_GETITEMPOSITION" => c_LVM_GETITEMPOSITION),
            (getter "LVM_GETITEMRECT" => c_LVM_GETITEMRECT),
            (getter "LVM_GETITEMSPACING" => c_LVM_GETITEMSPACING),
            (getter "LVM_GETITEMSTATE" => c_LVM_GETITEMSTATE),
            (getter "LVM_GETITEMTEXTA" => c_LVM_GETITEMTEXTA),
            (getter "LVM_GETITEMTEXTW" => c_LVM_GETITEMTEXTW),
            (getter "LVM_GETITEMW" => c_LVM_GETITEMW),
            (getter "LVM_GETNEXTITEM" => c_LVM_GETNEXTITEM),
            (getter "LVM_GETNEXTITEMINDEX" => c_LVM_GETNEXTITEMINDEX),
            (getter "LVM_GETNUMBEROFWORKAREAS" => c_LVM_GETNUMBEROFWORKAREAS),
            (getter "LVM_GETORIGIN" => c_LVM_GETORIGIN),
            (getter "LVM_GETOUTLINECOLOR" => c_LVM_GETOUTLINECOLOR),
            (getter "LVM_GETSELECTEDCOLUMN" => c_LVM_GETSELECTEDCOLUMN),
            (getter "LVM_GETSELECTEDCOUNT" => c_LVM_GETSELECTEDCOUNT),
            (getter "LVM_GETSELECTIONMARK" => c_LVM_GETSELECTIONMARK),
            (getter "LVM_GETSTRINGWIDTHA" => c_LVM_GETSTRINGWIDTHA),
            (getter "LVM_GETSTRINGWIDTHW" => c_LVM_GETSTRINGWIDTHW),
            (getter "LVM_GETSUBITEMRECT" => c_LVM_GETSUBITEMRECT),
            (getter "LVM_GETTEXTBKCOLOR" => c_LVM_GETTEXTBKCOLOR),
            (getter "LVM_GETTEXTCOLOR" => c_LVM_GETTEXTCOLOR),
            (getter "LVM_GETTILEINFO" => c_LVM_GETTILEINFO),
            (getter "LVM_GETTILEVIEWINFO" => c_LVM_GETTILEVIEWINFO),
            (getter "LVM_GETTOOLTIPS" => c_LVM_GETTOOLTIPS),
            (getter "LVM_GETTOPINDEX" => c_LVM_GETTOPINDEX),
            (getter "LVM_GETUNICODEFORMAT" => c_LVM_GETUNICODEFORMAT),
            (getter "LVM_GETVIEW" => c_LVM_GETVIEW),
            (getter "LVM_GETVIEWRECT" => c_LVM_GETVIEWRECT),
            (getter "LVM_GETWORKAREAS" => c_LVM_GETWORKAREAS),
            (getter "LVM_HASGROUP" => c_LVM_HASGROUP),
            (getter "LVM_HITTEST" => c_LVM_HITTEST),
            (getter "LVM_INSERTCOLUMNA" => c_LVM_INSERTCOLUMNA),
            (getter "LVM_INSERTCOLUMNW" => c_LVM_INSERTCOLUMNW),
            (getter "LVM_INSERTGROUP" => c_LVM_INSERTGROUP),
            (getter "LVM_INSERTGROUPSORTED" => c_LVM_INSERTGROUPSORTED),
            (getter "LVM_INSERTITEM" => c_LVM_INSERTITEM),
            (getter "LVM_INSERTITEMA" => c_LVM_INSERTITEMA),
            (getter "LVM_INSERTITEMW" => c_LVM_INSERTITEMW),
            (getter "LVM_INSERTMARKHITTEST" => c_LVM_INSERTMARKHITTEST),
            (getter "LVM_ISGROUPVIEWENABLED" => c_LVM_ISGROUPVIEWENABLED),
            (getter "LVM_ISITEMVISIBLE" => c_LVM_ISITEMVISIBLE),
            (getter "LVM_MAPIDTOINDEX" => c_LVM_MAPIDTOINDEX),
            (getter "LVM_MAPINDEXTOID" => c_LVM_MAPINDEXTOID),
            (getter "LVM_MOVEGROUP" => c_LVM_MOVEGROUP),
            (getter "LVM_MOVEITEMTOGROUP" => c_LVM_MOVEITEMTOGROUP),
            (getter "LVM_REDRAWITEMS" => c_LVM_REDRAWITEMS),
            (getter "LVM_REMOVEALLGROUPS" => c_LVM_REMOVEALLGROUPS),
            (getter "LVM_REMOVEGROUP" => c_LVM_REMOVEGROUP),
            (getter "LVM_SCROLL" => c_LVM_SCROLL),
            (getter "LVM_SETBKCOLOR" => c_LVM_SETBKCOLOR),
            (getter "LVM_SETBKIMAGE" => c_LVM_SETBKIMAGE),
            (getter "LVM_SETBKIMAGEA" => c_LVM_SETBKIMAGEA),
            (getter "LVM_SETBKIMAGEW" => c_LVM_SETBKIMAGEW),
            (getter "LVM_SETCALLBACKMASK" => c_LVM_SETCALLBACKMASK),
            (getter "LVM_SETCOLUMNA" => c_LVM_SETCOLUMNA),
            (getter "LVM_SETCOLUMNORDERARRAY" => c_LVM_SETCOLUMNORDERARRAY),
            (getter "LVM_SETCOLUMNW" => c_LVM_SETCOLUMNW),
            (getter "LVM_SETCOLUMNWIDTH" => c_LVM_SETCOLUMNWIDTH),
            (getter "LVM_SETEXTENDEDLISTVIEWSTYLE" => c_LVM_SETEXTENDEDLISTVIEWSTYLE),
            (getter "LVM_SETGROUPINFO" => c_LVM_SETGROUPINFO),
            (getter "LVM_SETGROUPMETRICS" => c_LVM_SETGROUPMETRICS),
            (getter "LVM_SETHOTCURSOR" => c_LVM_SETHOTCURSOR),
            (getter "LVM_SETHOTITEM" => c_LVM_SETHOTITEM),
            (getter "LVM_SETHOVERTIME" => c_LVM_SETHOVERTIME),
            (getter "LVM_SETICONSPACING" => c_LVM_SETICONSPACING),
            (getter "LVM_SETIMAGELIST" => c_LVM_SETIMAGELIST),
            (getter "LVM_SETINSERTMARK" => c_LVM_SETINSERTMARK),
            (getter "LVM_SETINSERTMARKCOLOR" => c_LVM_SETINSERTMARKCOLOR),
            (getter "LVM_SETITEM" => c_LVM_SETITEM),
            (getter "LVM_SETITEMA" => c_LVM_SETITEMA),
            (getter "LVM_SETITEMCOUNT" => c_LVM_SETITEMCOUNT),
            (getter "LVM_SETITEMINDEXSTATE" => c_LVM_SETITEMINDEXSTATE),
            (getter "LVM_SETITEMPOSITION" => c_LVM_SETITEMPOSITION),
            (getter "LVM_SETITEMPOSITION32" => c_LVM_SETITEMPOSITION32),
            (getter "LVM_SETITEMSTATE" => c_LVM_SETITEMSTATE),
            (getter "LVM_SETITEMTEXTA" => c_LVM_SETITEMTEXTA),
            (getter "LVM_SETITEMTEXTW" => c_LVM_SETITEMTEXTW),
            (getter "LVM_SETITEMW" => c_LVM_SETITEMW),
            (getter "LVM_SETOUTLINECOLOR" => c_LVM_SETOUTLINECOLOR),
            (getter "LVM_SETSELECTEDCOLUMN" => c_LVM_SETSELECTEDCOLUMN),
            (getter "LVM_SETSELECTIONMARK" => c_LVM_SETSELECTIONMARK),
            (getter "LVM_SETTEXTBKCOLOR" => c_LVM_SETTEXTBKCOLOR),
            (getter "LVM_SETTEXTCOLOR" => c_LVM_SETTEXTCOLOR),
            (getter "LVM_SETTILEINFO" => c_LVM_SETTILEINFO),
            (getter "LVM_SETTILEVIEWINFO" => c_LVM_SETTILEVIEWINFO),
            (getter "LVM_SETTOOLTIPS" => c_LVM_SETTOOLTIPS),
            (getter "LVM_SETUNICODEFORMAT" => c_LVM_SETUNICODEFORMAT),
            (getter "LVM_SETVIEW" => c_LVM_SETVIEW),
            (getter "LVM_SETWORKAREAS" => c_LVM_SETWORKAREAS),
            (getter "LVM_SORTGROUPS" => c_LVM_SORTGROUPS),
            (getter "LVM_SORTITEMS" => c_LVM_SORTITEMS),
            (getter "LVM_SORTITEMSEX" => c_LVM_SORTITEMSEX),
            (getter "LVM_SUBITEMHITTEST" => c_LVM_SUBITEMHITTEST),
            (getter "LVM_UPDATE" => c_LVM_UPDATE),
            (getter "LVNI_ABOVE" => c_LVNI_ABOVE),
            (getter "LVNI_ALL" => c_LVNI_ALL),
            (getter "LVNI_BELOW" => c_LVNI_BELOW),
            (getter "LVNI_CUT" => c_LVNI_CUT),
            (getter "LVNI_DIRECTIONMASK" => c_LVNI_DIRECTIONMASK),
            (getter "LVNI_DROPHILITED" => c_LVNI_DROPHILITED),
            (getter "LVNI_FOCUSED" => c_LVNI_FOCUSED),
            (getter "LVNI_PREVIOUS" => c_LVNI_PREVIOUS),
            (getter "LVNI_SAMEGROUPONLY" => c_LVNI_SAMEGROUPONLY),
            (getter "LVNI_SELECTED" => c_LVNI_SELECTED),
            (getter "LVNI_STATEMASK" => c_LVNI_STATEMASK),
            (getter "LVNI_TOLEFT" => c_LVNI_TOLEFT),
            (getter "LVNI_TORIGHT" => c_LVNI_TORIGHT),
            (getter "LVNI_VISIBLEONLY" => c_LVNI_VISIBLEONLY),
            (getter "LVNI_VISIBLEORDER" => c_LVNI_VISIBLEORDER),
            (getter "LVN_BEGINDRAG" => c_LVN_BEGINDRAG),
            (getter "LVN_BEGINLABELEDIT" => c_LVN_BEGINLABELEDIT),
            (getter "LVN_BEGINLABELEDITA" => c_LVN_BEGINLABELEDITA),
            (getter "LVN_BEGINLABELEDITW" => c_LVN_BEGINLABELEDITW),
            (getter "LVN_BEGINRDRAG" => c_LVN_BEGINRDRAG),
            (getter "LVN_BEGINSCROLL" => c_LVN_BEGINSCROLL),
            (getter "LVN_COLUMNCLICK" => c_LVN_COLUMNCLICK),
            (getter "LVN_COLUMNDROPDOWN" => c_LVN_COLUMNDROPDOWN),
            (getter "LVN_COLUMNOVERFLOWCLICK" => c_LVN_COLUMNOVERFLOWCLICK),
            (getter "LVN_DELETEALLITEMS" => c_LVN_DELETEALLITEMS),
            (getter "LVN_DELETEITEM" => c_LVN_DELETEITEM),
            (getter "LVN_ENDLABELEDIT" => c_LVN_ENDLABELEDIT),
            (getter "LVN_ENDLABELEDITA" => c_LVN_ENDLABELEDITA),
            (getter "LVN_ENDLABELEDITW" => c_LVN_ENDLABELEDITW),
            (getter "LVN_ENDSCROLL" => c_LVN_ENDSCROLL),
            (getter "LVN_GETDISPINFO" => c_LVN_GETDISPINFO),
            (getter "LVN_GETDISPINFOA" => c_LVN_GETDISPINFOA),
            (getter "LVN_GETDISPINFOW" => c_LVN_GETDISPINFOW),
            (getter "LVN_GETEMPTYMARKUP" => c_LVN_GETEMPTYMARKUP),
            (getter "LVN_GETINFOTIP" => c_LVN_GETINFOTIP),
            (getter "LVN_GETINFOTIPA" => c_LVN_GETINFOTIPA),
            (getter "LVN_GETINFOTIPW" => c_LVN_GETINFOTIPW),
            (getter "LVN_HOTTRACK" => c_LVN_HOTTRACK),
            (getter "LVN_INCREMENTALSEARCH" => c_LVN_INCREMENTALSEARCH),
            (getter "LVN_INCREMENTALSEARCHA" => c_LVN_INCREMENTALSEARCHA),
            (getter "LVN_INCREMENTALSEARCHW" => c_LVN_INCREMENTALSEARCHW),
            (getter "LVN_INSERTITEM" => c_LVN_INSERTITEM),
            (getter "LVN_ITEMACTIVATE" => c_LVN_ITEMACTIVATE),
            (getter "LVN_ITEMCHANGED" => c_LVN_ITEMCHANGED),
            (getter "LVN_ITEMCHANGING" => c_LVN_ITEMCHANGING),
            (getter "LVN_KEYDOWN" => c_LVN_KEYDOWN),
            (getter "LVN_LINKCLICK" => c_LVN_LINKCLICK),
            (getter "LVN_MARQUEEBEGIN" => c_LVN_MARQUEEBEGIN),
            (getter "LVN_ODCACHEHINT" => c_LVN_ODCACHEHINT),
            (getter "LVN_ODFINDITEM" => c_LVN_ODFINDITEM),
            (getter "LVN_ODFINDITEMA" => c_LVN_ODFINDITEMA),
            (getter "LVN_ODFINDITEMW" => c_LVN_ODFINDITEMW),
            (getter "LVN_ODSTATECHANGED" => c_LVN_ODSTATECHANGED),
            (getter "LVN_SETDISPINFO" => c_LVN_SETDISPINFO),
            (getter "LVN_SETDISPINFOA" => c_LVN_SETDISPINFOA),
            (getter "LVN_SETDISPINFOW" => c_LVN_SETDISPINFOW),
            (getter "LVS_ALIGNLEFT" => c_LVS_ALIGNLEFT),
            (getter "LVS_ALIGNMASK" => c_LVS_ALIGNMASK),
            (getter "LVS_ALIGNTOP" => c_LVS_ALIGNTOP),
            (getter "LVS_AUTOARRANGE" => c_LVS_AUTOARRANGE),
            (getter "LVS_EDITLABELS" => c_LVS_EDITLABELS),
            (getter "LVS_EX_AUTOAUTOARRANGE" => c_LVS_EX_AUTOAUTOARRANGE),
            (getter "LVS_EX_AUTOCHECKSELECT" => c_LVS_EX_AUTOCHECKSELECT),
            (getter "LVS_EX_AUTOSIZECOLUMNS" => c_LVS_EX_AUTOSIZECOLUMNS),
            (getter "LVS_EX_BORDERSELECT" => c_LVS_EX_BORDERSELECT),
            (getter "LVS_EX_CHECKBOXES" => c_LVS_EX_CHECKBOXES),
            (getter "LVS_EX_COLUMNOVERFLOW" => c_LVS_EX_COLUMNOVERFLOW),
            (getter "LVS_EX_COLUMNSNAPPOINTS" => c_LVS_EX_COLUMNSNAPPOINTS),
            (getter "LVS_EX_DOUBLEBUFFER" => c_LVS_EX_DOUBLEBUFFER),
            (getter "LVS_EX_FLATSB" => c_LVS_EX_FLATSB),
            (getter "LVS_EX_FULLROWSELECT" => c_LVS_EX_FULLROWSELECT),
            (getter "LVS_EX_GRIDLINES" => c_LVS_EX_GRIDLINES),
            (getter "LVS_EX_HEADERDRAGDROP" => c_LVS_EX_HEADERDRAGDROP),
            (getter "LVS_EX_HEADERINALLVIEWS" => c_LVS_EX_HEADERINALLVIEWS),
            (getter "LVS_EX_HIDELABELS" => c_LVS_EX_HIDELABELS),
            (getter "LVS_EX_INFOTIP" => c_LVS_EX_INFOTIP),
            (getter "LVS_EX_JUSTIFYCOLUMNS" => c_LVS_EX_JUSTIFYCOLUMNS),
            (getter "LVS_EX_LABELTIP" => c_LVS_EX_LABELTIP),
            (getter "LVS_EX_MULTIWORKAREAS" => c_LVS_EX_MULTIWORKAREAS),
            (getter "LVS_EX_ONECLICKACTIVATE" => c_LVS_EX_ONECLICKACTIVATE),
            (getter "LVS_EX_REGIONAL" => c_LVS_EX_REGIONAL),
            (getter "LVS_EX_SIMPLESELECT" => c_LVS_EX_SIMPLESELECT),
            (getter "LVS_EX_SINGLEROW" => c_LVS_EX_SINGLEROW),
            (getter "LVS_EX_SNAPTOGRID" => c_LVS_EX_SNAPTOGRID),
            (getter "LVS_EX_SUBITEMIMAGES" => c_LVS_EX_SUBITEMIMAGES),
            (getter "LVS_EX_TRACKSELECT" => c_LVS_EX_TRACKSELECT),
            (getter "LVS_EX_TRANSPARENTBKGND" => c_LVS_EX_TRANSPARENTBKGND),
            (getter "LVS_EX_TRANSPARENTSHADOWTEXT" => c_LVS_EX_TRANSPARENTSHADOWTEXT),
            (getter "LVS_EX_TWOCLICKACTIVATE" => c_LVS_EX_TWOCLICKACTIVATE),
            (getter "LVS_EX_UNDERLINECOLD" => c_LVS_EX_UNDERLINECOLD),
            (getter "LVS_EX_UNDERLINEHOT" => c_LVS_EX_UNDERLINEHOT),
            (getter "LVS_ICON" => c_LVS_ICON),
            (getter "LVS_LIST" => c_LVS_LIST),
            (getter "LVS_NOCOLUMNHEADER" => c_LVS_NOCOLUMNHEADER),
            (getter "LVS_NOLABELWRAP" => c_LVS_NOLABELWRAP),
            (getter "LVS_NOSCROLL" => c_LVS_NOSCROLL),
            (getter "LVS_NOSORTHEADER" => c_LVS_NOSORTHEADER),
            (getter "LVS_OWNERDATA" => c_LVS_OWNERDATA),
            (getter "LVS_OWNERDRAWFIXED" => c_LVS_OWNERDRAWFIXED),
            (getter "LVS_REPORT" => c_LVS_REPORT),
            (getter "LVS_SHAREIMAGELISTS" => c_LVS_SHAREIMAGELISTS),
            (getter "LVS_SHOWSELALWAYS" => c_LVS_SHOWSELALWAYS),
            (getter "LVS_SINGLESEL" => c_LVS_SINGLESEL),
            (getter "LVS_SMALLICON" => c_LVS_SMALLICON),
            (getter "LVS_SORTASCENDING" => c_LVS_SORTASCENDING),
            (getter "LVS_SORTDESCENDING" => c_LVS_SORTDESCENDING),
            (getter "LVS_TYPEMASK" => c_LVS_TYPEMASK),
            (getter "LVS_TYPESTYLEMASK" => c_LVS_TYPESTYLEMASK),
            (getter "MB_ABORTRETRYIGNORE" => c_MB_ABORTRETRYIGNORE),
            (getter "MB_APPLMODAL" => c_MB_APPLMODAL),
            (getter "MB_CANCELTRYCONTINUE" => c_MB_CANCELTRYCONTINUE),
            (getter "MB_DEFAULT_DESKTOP_ONLY" => c_MB_DEFAULT_DESKTOP_ONLY),
            (getter "MB_DEFBUTTON1" => c_MB_DEFBUTTON1),
            (getter "MB_DEFBUTTON2" => c_MB_DEFBUTTON2),
            (getter "MB_DEFBUTTON3" => c_MB_DEFBUTTON3),
            (getter "MB_DEFBUTTON4" => c_MB_DEFBUTTON4),
            (getter "MB_HELP" => c_MB_HELP),
            (getter "MB_ICONASTERISK" => c_MB_ICONASTERISK),
            (getter "MB_ICONERROR" => c_MB_ICONERROR),
            (getter "MB_ICONEXCLAMATION" => c_MB_ICONEXCLAMATION),
            (getter "MB_ICONHAND" => c_MB_ICONHAND),
            (getter "MB_ICONINFORMATION" => c_MB_ICONINFORMATION),
            (getter "MB_ICONQUESTION" => c_MB_ICONQUESTION),
            (getter "MB_ICONSTOP" => c_MB_ICONSTOP),
            (getter "MB_ICONWARNING" => c_MB_ICONWARNING),
            (getter "MB_OK" => c_MB_OK),
            (getter "MB_OKCANCEL" => c_MB_OKCANCEL),
            (getter "MB_OWNER_CENTER" => c_MB_OWNER_CENTER),
            (getter "MB_RETRYCANCEL" => c_MB_RETRYCANCEL),
            (getter "MB_RIGHT" => c_MB_RIGHT),
            (getter "MB_RTLREADING" => c_MB_RTLREADING),
            (getter "MB_SERVICE_NOTIFICATION" => c_MB_SERVICE_NOTIFICATION),
            (getter "MB_SERVICE_NOTIFICATION_NT3X" => c_MB_SERVICE_NOTIFICATION_NT3X),
            (getter "MB_SETFOREGROUND" => c_MB_SETFOREGROUND),
            (getter "MB_SYSTEMMODAL" => c_MB_SYSTEMMODAL),
            (getter "MB_TASKMODAL" => c_MB_TASKMODAL),
            (getter "MB_TOPMOST" => c_MB_TOPMOST),
            (getter "MB_YESNO" => c_MB_YESNO),
            (getter "MB_YESNOCANCEL" => c_MB_YESNOCANCEL),
            (getter "NULL_BRUSH" => c_NULL_BRUSH),
            (getter "ODA_DRAWENTIRE" => c_ODA_DRAWENTIRE),
            (getter "ODA_FOCUS" => c_ODA_FOCUS),
            (getter "ODA_SELECT" => c_ODA_SELECT),
            (getter "ODS_CHECKED" => c_ODS_CHECKED),
            (getter "ODS_COMBOBOXEDIT" => c_ODS_COMBOBOXEDIT),
            (getter "ODS_DEFAULT" => c_ODS_DEFAULT),
            (getter "ODS_DISABLED" => c_ODS_DISABLED),
            (getter "ODS_FOCUS" => c_ODS_FOCUS),
            (getter "ODS_GRAYED" => c_ODS_GRAYED),
            (getter "ODS_SELECTED" => c_ODS_SELECTED),
            (getter "ODT_BUTTON" => c_ODT_BUTTON),
            (getter "ODT_COMBOBOX" => c_ODT_COMBOBOX),
            (getter "ODT_LISTBOX" => c_ODT_LISTBOX),
            (getter "ODT_LISTVIEW" => c_ODT_LISTVIEW),
            (getter "ODT_MENU" => c_ODT_MENU),
            (getter "ODT_STATIC" => c_ODT_STATIC),
            (getter "ODT_TAB" => c_ODT_TAB),
            (getter "PBM_DELTAPOS" => c_PBM_DELTAPOS),
            (getter "PBM_GETBARCOLOR" => c_PBM_GETBARCOLOR),
            (getter "PBM_GETBKCOLOR" => c_PBM_GETBKCOLOR),
            (getter "PBM_GETPOS" => c_PBM_GETPOS),
            (getter "PBM_GETRANGE" => c_PBM_GETRANGE),
            (getter "PBM_GETSTATE" => c_PBM_GETSTATE),
            (getter "PBM_GETSTEP" => c_PBM_GETSTEP),
            (getter "PBM_SETBARCOLOR" => c_PBM_SETBARCOLOR),
            (getter "PBM_SETBKCOLOR" => c_PBM_SETBKCOLOR),
            (getter "PBM_SETMARQUEE" => c_PBM_SETMARQUEE),
            (getter "PBM_SETPOS" => c_PBM_SETPOS),
            (getter "PBM_SETRANGE" => c_PBM_SETRANGE),
            (getter "PBM_SETRANGE32" => c_PBM_SETRANGE32),
            (getter "PBM_SETSTATE" => c_PBM_SETSTATE),
            (getter "PBM_SETSTEP" => c_PBM_SETSTEP),
            (getter "PBM_STEPIT" => c_PBM_STEPIT),
            (getter "PBST_ERROR" => c_PBST_ERROR),
            (getter "PBST_NORMAL" => c_PBST_NORMAL),
            (getter "PBST_PAUSED" => c_PBST_PAUSED),
            (getter "PBS_MARQUEE" => c_PBS_MARQUEE),
            (getter "PBS_SMOOTH" => c_PBS_SMOOTH),
            (getter "PBS_SMOOTHREVERSE" => c_PBS_SMOOTHREVERSE),
            (getter "PBS_VERTICAL" => c_PBS_VERTICAL),
            (getter "PROP_LG_CXDLG" => c_PROP_LG_CXDLG),
            (getter "PROP_LG_CYDLG" => c_PROP_LG_CYDLG),
            (getter "PROP_MED_CXDLG" => c_PROP_MED_CXDLG),
            (getter "PROP_MED_CYDLG" => c_PROP_MED_CYDLG),
            (getter "PROP_SM_CXDLG" => c_PROP_SM_CXDLG),
            (getter "PROP_SM_CYDLG" => c_PROP_SM_CYDLG),
            (getter "PSBTN_APPLYNOW" => c_PSBTN_APPLYNOW),
            (getter "PSBTN_BACK" => c_PSBTN_BACK),
            (getter "PSBTN_CANCEL" => c_PSBTN_CANCEL),
            (getter "PSBTN_FINISH" => c_PSBTN_FINISH),
            (getter "PSBTN_HELP" => c_PSBTN_HELP),
            (getter "PSBTN_MAX" => c_PSBTN_MAX),
            (getter "PSBTN_NEXT" => c_PSBTN_NEXT),
            (getter "PSBTN_OK" => c_PSBTN_OK),
            (getter "PSM_ADDPAGE" => c_PSM_ADDPAGE),
            (getter "PSM_APPLY" => c_PSM_APPLY),
            (getter "PSM_CANCELTOCLOSE" => c_PSM_CANCELTOCLOSE),
            (getter "PSM_CHANGED" => c_PSM_CHANGED),
            (getter "PSM_ENABLEWIZBUTTONS" => c_PSM_ENABLEWIZBUTTONS),
            (getter "PSM_GETCURRENTPAGEHWND" => c_PSM_GETCURRENTPAGEHWND),
            (getter "PSM_GETRESULT" => c_PSM_GETRESULT),
            (getter "PSM_GETTABCONTROL" => c_PSM_GETTABCONTROL),
            (getter "PSM_HWNDTOINDEX" => c_PSM_HWNDTOINDEX),
            (getter "PSM_IDTOINDEX" => c_PSM_IDTOINDEX),
            (getter "PSM_INDEXTOHWND" => c_PSM_INDEXTOHWND),
            (getter "PSM_INDEXTOID" => c_PSM_INDEXTOID),
            (getter "PSM_INDEXTOPAGE" => c_PSM_INDEXTOPAGE),
            (getter "PSM_INSERTPAGE" => c_PSM_INSERTPAGE),
            (getter "PSM_ISDIALOGMESSAGE" => c_PSM_ISDIALOGMESSAGE),
            (getter "PSM_PAGETOINDEX" => c_PSM_PAGETOINDEX),
            (getter "PSM_PRESSBUTTON" => c_PSM_PRESSBUTTON),
            (getter "PSM_QUERYSIBLINGS" => c_PSM_QUERYSIBLINGS),
            (getter "PSM_REBOOTSYSTEM" => c_PSM_REBOOTSYSTEM),
            (getter "PSM_RECALCPAGESIZES" => c_PSM_RECALCPAGESIZES),
            (getter "PSM_REMOVEPAGE" => c_PSM_REMOVEPAGE),
            (getter "PSM_RESTARTWINDOWS" => c_PSM_RESTARTWINDOWS),
            (getter "PSM_SETBUTTONTEXT" => c_PSM_SETBUTTONTEXT),
            (getter "PSM_SETCURSEL" => c_PSM_SETCURSEL),
            (getter "PSM_SETCURSELID" => c_PSM_SETCURSELID),
            (getter "PSM_SETFINISHTEXT" => c_PSM_SETFINISHTEXT),
            (getter "PSM_SETHEADERSUBTITLE" => c_PSM_SETHEADERSUBTITLE),
            (getter "PSM_SETHEADERTITLE" => c_PSM_SETHEADERTITLE),
            (getter "PSM_SETNEXTTEXT" => c_PSM_SETNEXTTEXT),
            (getter "PSM_SETTITLE" => c_PSM_SETTITLE),
            (getter "PSM_SETWIZBUTTONS" => c_PSM_SETWIZBUTTONS),
            (getter "PSM_SHOWWIZBUTTONS" => c_PSM_SHOWWIZBUTTONS),
            (getter "PSM_UNCHANGED" => c_PSM_UNCHANGED),
            (getter "PSNRET_INVALID" => c_PSNRET_INVALID),
            (getter "PSNRET_INVALID_NOCHANGEPAGE" => c_PSNRET_INVALID_NOCHANGEPAGE),
            (getter "PSNRET_MESSAGEHANDLED" => c_PSNRET_MESSAGEHANDLED),
            (getter "PSNRET_NOERROR" => c_PSNRET_NOERROR),
            (getter "PSN_APPLY" => c_PSN_APPLY),
            (getter "PSN_GETOBJECT" => c_PSN_GETOBJECT),
            (getter "PSN_HELP" => c_PSN_HELP),
            (getter "PSN_KILLACTIVE" => c_PSN_KILLACTIVE),
            (getter "PSN_QUERYCANCEL" => c_PSN_QUERYCANCEL),
            (getter "PSN_QUERYINITIALFOCUS" => c_PSN_QUERYINITIALFOCUS),
            (getter "PSN_RESET" => c_PSN_RESET),
            (getter "PSN_SETACTIVE" => c_PSN_SETACTIVE),
            (getter "PSN_TRANSLATEACCELERATOR" => c_PSN_TRANSLATEACCELERATOR),
            (getter "PSN_WIZBACK" => c_PSN_WIZBACK),
            (getter "PSN_WIZFINISH" => c_PSN_WIZFINISH),
            (getter "PSN_WIZNEXT" => c_PSN_WIZNEXT),
            (getter "PSWIZBF_ELEVATIONREQUIRED" => c_PSWIZBF_ELEVATIONREQUIRED),
            (getter "PSWIZB_BACK" => c_PSWIZB_BACK),
            (getter "PSWIZB_CANCEL" => c_PSWIZB_CANCEL),
            (getter "PSWIZB_DISABLEDFINISH" => c_PSWIZB_DISABLEDFINISH),
            (getter "PSWIZB_FINISH" => c_PSWIZB_FINISH),
            (getter "PSWIZB_NEXT" => c_PSWIZB_NEXT),
            (getter "PSWIZB_RESTORE" => c_PSWIZB_RESTORE),
            (getter "PSWIZB_SHOW" => c_PSWIZB_SHOW),
            (getter "PSWIZF_SETCOLOR" => c_PSWIZF_SETCOLOR),
            (getter "SBM_ENABLE_ARROWS" => c_SBM_ENABLE_ARROWS),
            (getter "SBM_GETPOS" => c_SBM_GETPOS),
            (getter "SBM_GETRANGE" => c_SBM_GETRANGE),
            (getter "SBM_GETSCROLLBARINFO" => c_SBM_GETSCROLLBARINFO),
            (getter "SBM_GETSCROLLINFO" => c_SBM_GETSCROLLINFO),
            (getter "SBM_SETPOS" => c_SBM_SETPOS),
            (getter "SBM_SETRANGE" => c_SBM_SETRANGE),
            (getter "SBM_SETRANGEREDRAW" => c_SBM_SETRANGEREDRAW),
            (getter "SBM_SETSCROLLINFO" => c_SBM_SETSCROLLINFO),
            (getter "SBS_BOTTOMALIGN" => c_SBS_BOTTOMALIGN),
            (getter "SBS_HORZ" => c_SBS_HORZ),
            (getter "SBS_LEFTALIGN" => c_SBS_LEFTALIGN),
            (getter "SBS_RIGHTALIGN" => c_SBS_RIGHTALIGN),
            (getter "SBS_SIZEBOX" => c_SBS_SIZEBOX),
            (getter "SBS_SIZEBOXBOTTOMRIGHTALIGN" => c_SBS_SIZEBOXBOTTOMRIGHTALIGN),
            (getter "SBS_SIZEBOXTOPLEFTALIGN" => c_SBS_SIZEBOXTOPLEFTALIGN),
            (getter "SBS_SIZEGRIP" => c_SBS_SIZEGRIP),
            (getter "SBS_TOPALIGN" => c_SBS_TOPALIGN),
            (getter "SBS_VERT" => c_SBS_VERT),
            (getter "SB_BOTTOM" => c_SB_BOTTOM),
            (getter "SB_ENDSCROLL" => c_SB_ENDSCROLL),
            (getter "SB_LEFT" => c_SB_LEFT),
            (getter "SB_LINEDOWN" => c_SB_LINEDOWN),
            (getter "SB_LINELEFT" => c_SB_LINELEFT),
            (getter "SB_LINERIGHT" => c_SB_LINERIGHT),
            (getter "SB_LINEUP" => c_SB_LINEUP),
            (getter "SB_PAGEDOWN" => c_SB_PAGEDOWN),
            (getter "SB_PAGELEFT" => c_SB_PAGELEFT),
            (getter "SB_PAGERIGHT" => c_SB_PAGERIGHT),
            (getter "SB_PAGEUP" => c_SB_PAGEUP),
            (getter "SB_RIGHT" => c_SB_RIGHT),
            (getter "SB_THUMBPOSITION" => c_SB_THUMBPOSITION),
            (getter "SB_THUMBTRACK" => c_SB_THUMBTRACK),
            (getter "SB_TOP" => c_SB_TOP),
            (getter "SIF_ALL" => c_SIF_ALL),
            (getter "SIF_DISABLENOSCROLL" => c_SIF_DISABLENOSCROLL),
            (getter "SIF_PAGE" => c_SIF_PAGE),
            (getter "SIF_POS" => c_SIF_POS),
            (getter "SIF_RANGE" => c_SIF_RANGE),
            (getter "SIF_TRACKPOS" => c_SIF_TRACKPOS),
            (getter "SS_BITMAP" => c_SS_BITMAP),
            (getter "SS_BLACKFRAME" => c_SS_BLACKFRAME),
            (getter "SS_BLACKRECT" => c_SS_BLACKRECT),
            (getter "SS_CENTER" => c_SS_CENTER),
            (getter "SS_CENTERIMAGE" => c_SS_CENTERIMAGE),
            (getter "SS_EDITCONTROL" => c_SS_EDITCONTROL),
            (getter "SS_ELLIPSISMASK" => c_SS_ELLIPSISMASK),
            (getter "SS_ENDELLIPSIS" => c_SS_ENDELLIPSIS),
            (getter "SS_ENHMETAFILE" => c_SS_ENHMETAFILE),
            (getter "SS_ETCHEDFRAME" => c_SS_ETCHEDFRAME),
            (getter "SS_ETCHEDHORZ" => c_SS_ETCHEDHORZ),
            (getter "SS_ETCHEDVERT" => c_SS_ETCHEDVERT),
            (getter "SS_GRAYFRAME" => c_SS_GRAYFRAME),
            (getter "SS_GRAYRECT" => c_SS_GRAYRECT),
            (getter "SS_ICON" => c_SS_ICON),
            (getter "SS_LEFT" => c_SS_LEFT),
            (getter "SS_LEFTNOWORDWRAP" => c_SS_LEFTNOWORDWRAP),
            (getter "SS_NOPREFIX" => c_SS_NOPREFIX),
            (getter "SS_NOTIFY" => c_SS_NOTIFY),
            (getter "SS_OWNERDRAW" => c_SS_OWNERDRAW),
            (getter "SS_PATHELLIPSIS" => c_SS_PATHELLIPSIS),
            (getter "SS_REALSIZECONTROL" => c_SS_REALSIZECONTROL),
            (getter "SS_REALSIZEIMAGE" => c_SS_REALSIZEIMAGE),
            (getter "SS_RIGHT" => c_SS_RIGHT),
            (getter "SS_RIGHTJUST" => c_SS_RIGHTJUST),
            (getter "SS_SIMPLE" => c_SS_SIMPLE),
            (getter "SS_SUNKEN" => c_SS_SUNKEN),
            (getter "SS_TYPEMASK" => c_SS_TYPEMASK),
            (getter "SS_USERITEM" => c_SS_USERITEM),
            (getter "SS_WHITEFRAME" => c_SS_WHITEFRAME),
            (getter "SS_WHITERECT" => c_SS_WHITERECT),
            (getter "SS_WORDELLIPSIS" => c_SS_WORDELLIPSIS),
            (getter "STM_GETICON" => c_STM_GETICON),
            (getter "STM_GETIMAGE" => c_STM_GETIMAGE),
            (getter "STM_MSGMAX" => c_STM_MSGMAX),
            (getter "STM_SETICON" => c_STM_SETICON),
            (getter "STM_SETIMAGE" => c_STM_SETIMAGE),
            (getter "STN_CLICKED" => c_STN_CLICKED),
            (getter "STN_DBLCLK" => c_STN_DBLCLK),
            (getter "STN_DISABLE" => c_STN_DISABLE),
            (getter "STN_ENABLE" => c_STN_ENABLE),
            (getter "SW_FORCEMINIMIZE" => c_SW_FORCEMINIMIZE),
            (getter "SW_HIDE" => c_SW_HIDE),
            (getter "SW_MAXIMIZE" => c_SW_MAXIMIZE),
            (getter "SW_MINIMIZE" => c_SW_MINIMIZE),
            (getter "SW_NORMAL" => c_SW_NORMAL),
            (getter "SW_RESTORE" => c_SW_RESTORE),
            (getter "SW_SHOW" => c_SW_SHOW),
            (getter "SW_SHOWDEFAULT" => c_SW_SHOWDEFAULT),
            (getter "SW_SHOWMAXIMIZED" => c_SW_SHOWMAXIMIZED),
            (getter "SW_SHOWMINIMIZED" => c_SW_SHOWMINIMIZED),
            (getter "SW_SHOWMINNOACTIVE" => c_SW_SHOWMINNOACTIVE),
            (getter "SW_SHOWNA" => c_SW_SHOWNA),
            (getter "SW_SHOWNOACTIVATE" => c_SW_SHOWNOACTIVATE),
            (getter "SW_SHOWNORMAL" => c_SW_SHOWNORMAL),
            (getter "TBCD_CHANNEL" => c_TBCD_CHANNEL),
            (getter "TBCD_THUMB" => c_TBCD_THUMB),
            (getter "TBCD_TICS" => c_TBCD_TICS),
            (getter "TBM_CLEARSEL" => c_TBM_CLEARSEL),
            (getter "TBM_CLEARTICS" => c_TBM_CLEARTICS),
            (getter "TBM_GETBUDDY" => c_TBM_GETBUDDY),
            (getter "TBM_GETCHANNELRECT" => c_TBM_GETCHANNELRECT),
            (getter "TBM_GETLINESIZE" => c_TBM_GETLINESIZE),
            (getter "TBM_GETNUMTICS" => c_TBM_GETNUMTICS),
            (getter "TBM_GETPAGESIZE" => c_TBM_GETPAGESIZE),
            (getter "TBM_GETPOS" => c_TBM_GETPOS),
            (getter "TBM_GETPTICS" => c_TBM_GETPTICS),
            (getter "TBM_GETRANGEMAX" => c_TBM_GETRANGEMAX),
            (getter "TBM_GETRANGEMIN" => c_TBM_GETRANGEMIN),
            (getter "TBM_GETSELEND" => c_TBM_GETSELEND),
            (getter "TBM_GETSELSTART" => c_TBM_GETSELSTART),
            (getter "TBM_GETTHUMBLENGTH" => c_TBM_GETTHUMBLENGTH),
            (getter "TBM_GETTHUMBRECT" => c_TBM_GETTHUMBRECT),
            (getter "TBM_GETTIC" => c_TBM_GETTIC),
            (getter "TBM_GETTICPOS" => c_TBM_GETTICPOS),
            (getter "TBM_GETTOOLTIPS" => c_TBM_GETTOOLTIPS),
            (getter "TBM_GETUNICODEFORMAT" => c_TBM_GETUNICODEFORMAT),
            (getter "TBM_SETBUDDY" => c_TBM_SETBUDDY),
            (getter "TBM_SETLINESIZE" => c_TBM_SETLINESIZE),
            (getter "TBM_SETPAGESIZE" => c_TBM_SETPAGESIZE),
            (getter "TBM_SETPOS" => c_TBM_SETPOS),
            (getter "TBM_SETRANGE" => c_TBM_SETRANGE),
            (getter "TBM_SETRANGEMAX" => c_TBM_SETRANGEMAX),
            (getter "TBM_SETRANGEMIN" => c_TBM_SETRANGEMIN),
            (getter "TBM_SETSEL" => c_TBM_SETSEL),
            (getter "TBM_SETSELEND" => c_TBM_SETSELEND),
            (getter "TBM_SETSELSTART" => c_TBM_SETSELSTART),
            (getter "TBM_SETTHUMBLENGTH" => c_TBM_SETTHUMBLENGTH),
            (getter "TBM_SETTIC" => c_TBM_SETTIC),
            (getter "TBM_SETTICFREQ" => c_TBM_SETTICFREQ),
            (getter "TBM_SETTIPSIDE" => c_TBM_SETTIPSIDE),
            (getter "TBM_SETTOOLTIPS" => c_TBM_SETTOOLTIPS),
            (getter "TBM_SETUNICODEFORMAT" => c_TBM_SETUNICODEFORMAT),
            (getter "TBS_AUTOTICKS" => c_TBS_AUTOTICKS),
            (getter "TBS_BOTH" => c_TBS_BOTH),
            (getter "TBS_BOTTOM" => c_TBS_BOTTOM),
            (getter "TBS_DOWNISLEFT" => c_TBS_DOWNISLEFT),
            (getter "TBS_ENABLESELRANGE" => c_TBS_ENABLESELRANGE),
            (getter "TBS_FIXEDLENGTH" => c_TBS_FIXEDLENGTH),
            (getter "TBS_HORZ" => c_TBS_HORZ),
            (getter "TBS_LEFT" => c_TBS_LEFT),
            (getter "TBS_NOTHUMB" => c_TBS_NOTHUMB),
            (getter "TBS_NOTICKS" => c_TBS_NOTICKS),
            (getter "TBS_NOTIFYBEFOREMOVE" => c_TBS_NOTIFYBEFOREMOVE),
            (getter "TBS_REVERSED" => c_TBS_REVERSED),
            (getter "TBS_RIGHT" => c_TBS_RIGHT),
            (getter "TBS_TOOLTIPS" => c_TBS_TOOLTIPS),
            (getter "TBS_TOP" => c_TBS_TOP),
            (getter "TBS_TRANSPARENTBKGND" => c_TBS_TRANSPARENTBKGND),
            (getter "TBS_VERT" => c_TBS_VERT),
            (getter "TBTS_BOTTOM" => c_TBTS_BOTTOM),
            (getter "TBTS_LEFT" => c_TBTS_LEFT),
            (getter "TBTS_RIGHT" => c_TBTS_RIGHT),
            (getter "TBTS_TOP" => c_TBTS_TOP),
            (getter "TB_BOTTOM" => c_TB_BOTTOM),
            (getter "TB_ENDTRACK" => c_TB_ENDTRACK),
            (getter "TB_LINEDOWN" => c_TB_LINEDOWN),
            (getter "TB_LINEUP" => c_TB_LINEUP),
            (getter "TB_PAGEDOWN" => c_TB_PAGEDOWN),
            (getter "TB_PAGEUP" => c_TB_PAGEUP),
            (getter "TB_THUMBPOSITION" => c_TB_THUMBPOSITION),
            (getter "TB_THUMBTRACK" => c_TB_THUMBTRACK),
            (getter "TB_TOP" => c_TB_TOP),
            (getter "TCHT_NOWHERE" => c_TCHT_NOWHERE),
            (getter "TCHT_ONITEM" => c_TCHT_ONITEM),
            (getter "TCHT_ONITEMICON" => c_TCHT_ONITEMICON),
            (getter "TCHT_ONITEMLABEL" => c_TCHT_ONITEMLABEL),
            (getter "TCIF_IMAGE" => c_TCIF_IMAGE),
            (getter "TCIF_PARAM" => c_TCIF_PARAM),
            (getter "TCIF_RTLREADING" => c_TCIF_RTLREADING),
            (getter "TCIF_STATE" => c_TCIF_STATE),
            (getter "TCIF_TEXT" => c_TCIF_TEXT),
            (getter "TCIS_BUTTONPRESSED" => c_TCIS_BUTTONPRESSED),
            (getter "TCIS_HIGHLIGHTED" => c_TCIS_HIGHLIGHTED),
            (getter "TCM_ADJUSTRECT" => c_TCM_ADJUSTRECT),
            (getter "TCM_DELETEALLITEMS" => c_TCM_DELETEALLITEMS),
            (getter "TCM_DELETEITEM" => c_TCM_DELETEITEM),
            (getter "TCM_DESELECTALL" => c_TCM_DESELECTALL),
            (getter "TCM_GETCURFOCUS" => c_TCM_GETCURFOCUS),
            (getter "TCM_GETCURSEL" => c_TCM_GETCURSEL),
            (getter "TCM_GETEXTENDEDSTYLE" => c_TCM_GETEXTENDEDSTYLE),
            (getter "TCM_GETIMAGELIST" => c_TCM_GETIMAGELIST),
            (getter "TCM_GETITEMCOUNT" => c_TCM_GETITEMCOUNT),
            (getter "TCM_GETITEMRECT" => c_TCM_GETITEMRECT),
            (getter "TCM_GETROWCOUNT" => c_TCM_GETROWCOUNT),
            (getter "TCM_GETTOOLTIPS" => c_TCM_GETTOOLTIPS),
            (getter "TCM_GETUNICODEFORMAT" => c_TCM_GETUNICODEFORMAT),
            (getter "TCM_HIGHLIGHTITEM" => c_TCM_HIGHLIGHTITEM),
            (getter "TCM_HITTEST" => c_TCM_HITTEST),
            (getter "TCM_REMOVEIMAGE" => c_TCM_REMOVEIMAGE),
            (getter "TCM_SETCURFOCUS" => c_TCM_SETCURFOCUS),
            (getter "TCM_SETCURSEL" => c_TCM_SETCURSEL),
            (getter "TCM_SETEXTENDEDSTYLE" => c_TCM_SETEXTENDEDSTYLE),
            (getter "TCM_SETIMAGELIST" => c_TCM_SETIMAGELIST),
            (getter "TCM_SETITEMEXTRA" => c_TCM_SETITEMEXTRA),
            (getter "TCM_SETITEMSIZE" => c_TCM_SETITEMSIZE),
            (getter "TCM_SETMINTABWIDTH" => c_TCM_SETMINTABWIDTH),
            (getter "TCM_SETPADDING" => c_TCM_SETPADDING),
            (getter "TCM_SETTOOLTIPS" => c_TCM_SETTOOLTIPS),
            (getter "TCM_SETUNICODEFORMAT" => c_TCM_SETUNICODEFORMAT),
            (getter "TCN_FOCUSCHANGE" => c_TCN_FOCUSCHANGE),
            (getter "TCN_GETOBJECT" => c_TCN_GETOBJECT),
            (getter "TCN_KEYDOWN" => c_TCN_KEYDOWN),
            (getter "TCN_SELCHANGE" => c_TCN_SELCHANGE),
            (getter "TCN_SELCHANGING" => c_TCN_SELCHANGING),
            (getter "TCS_BOTTOM" => c_TCS_BOTTOM),
            (getter "TCS_BUTTONS" => c_TCS_BUTTONS),
            (getter "TCS_EX_FLATSEPARATORS" => c_TCS_EX_FLATSEPARATORS),
            (getter "TCS_EX_REGISTERDROP" => c_TCS_EX_REGISTERDROP),
            (getter "TCS_FIXEDWIDTH" => c_TCS_FIXEDWIDTH),
            (getter "TCS_FLATBUTTONS" => c_TCS_FLATBUTTONS),
            (getter "TCS_FOCUSNEVER" => c_TCS_FOCUSNEVER),
            (getter "TCS_FOCUSONBUTTONDOWN" => c_TCS_FOCUSONBUTTONDOWN),
            (getter "TCS_FORCEICONLEFT" => c_TCS_FORCEICONLEFT),
            (getter "TCS_FORCELABELLEFT" => c_TCS_FORCELABELLEFT),
            (getter "TCS_HOTTRACK" => c_TCS_HOTTRACK),
            (getter "TCS_MULTILINE" => c_TCS_MULTILINE),
            (getter "TCS_MULTISELECT" => c_TCS_MULTISELECT),
            (getter "TCS_OWNERDRAWFIXED" => c_TCS_OWNERDRAWFIXED),
            (getter "TCS_RAGGEDRIGHT" => c_TCS_RAGGEDRIGHT),
            (getter "TCS_RIGHT" => c_TCS_RIGHT),
            (getter "TCS_RIGHTJUSTIFY" => c_TCS_RIGHTJUSTIFY),
            (getter "TCS_SCROLLOPPOSITE" => c_TCS_SCROLLOPPOSITE),
            (getter "TCS_SINGLELINE" => c_TCS_SINGLELINE),
            (getter "TCS_TABS" => c_TCS_TABS),
            (getter "TCS_TOOLTIPS" => c_TCS_TOOLTIPS),
            (getter "TCS_VERTICAL" => c_TCS_VERTICAL),
            (getter "TRBN_THUMBPOSCHANGING" => c_TRBN_THUMBPOSCHANGING),
            (getter "WB_ISDELIMITER" => c_WB_ISDELIMITER),
            (getter "WB_LEFT" => c_WB_LEFT),
            (getter "WB_RIGHT" => c_WB_RIGHT),
            (getter "WHITE_BRUSH" => c_WHITE_BRUSH),
            (getter "WIZ_BODYCX" => c_WIZ_BODYCX),
            (getter "WIZ_BODYX" => c_WIZ_BODYX),
            (getter "WIZ_CXBMP" => c_WIZ_CXBMP),
            (getter "WIZ_CXDLG" => c_WIZ_CXDLG),
            (getter "WIZ_CYDLG" => c_WIZ_CYDLG),
            (getter "WS_BORDER" => c_WS_BORDER),
            (getter "WS_CAPTION" => c_WS_CAPTION),
            (getter "WS_CHILD" => c_WS_CHILD),
            (getter "WS_CHILDWINDOW" => c_WS_CHILDWINDOW),
            (getter "WS_CLIPCHILDREN" => c_WS_CLIPCHILDREN),
            (getter "WS_CLIPSIBLINGS" => c_WS_CLIPSIBLINGS),
            (getter "WS_DISABLED" => c_WS_DISABLED),
            (getter "WS_DLGFRAME" => c_WS_DLGFRAME),
            (getter "WS_EX_ACCEPTFILES" => c_WS_EX_ACCEPTFILES),
            (getter "WS_EX_APPWINDOW" => c_WS_EX_APPWINDOW),
            (getter "WS_EX_CLIENTEDGE" => c_WS_EX_CLIENTEDGE),
            (getter "WS_EX_COMPOSITED" => c_WS_EX_COMPOSITED),
            (getter "WS_EX_CONTEXTHELP" => c_WS_EX_CONTEXTHELP),
            (getter "WS_EX_CONTROLPARENT" => c_WS_EX_CONTROLPARENT),
            (getter "WS_EX_DLGMODALFRAME" => c_WS_EX_DLGMODALFRAME),
            (getter "WS_EX_LAYERED" => c_WS_EX_LAYERED),
            (getter "WS_EX_LAYOUTRTL" => c_WS_EX_LAYOUTRTL),
            (getter "WS_EX_LEFT" => c_WS_EX_LEFT),
            (getter "WS_EX_LEFTSCROLLBAR" => c_WS_EX_LEFTSCROLLBAR),
            (getter "WS_EX_LTRREADING" => c_WS_EX_LTRREADING),
            (getter "WS_EX_MDICHILD" => c_WS_EX_MDICHILD),
            (getter "WS_EX_NOACTIVATE" => c_WS_EX_NOACTIVATE),
            (getter "WS_EX_NOINHERITLAYOUT" => c_WS_EX_NOINHERITLAYOUT),
            (getter "WS_EX_NOPARENTNOTIFY" => c_WS_EX_NOPARENTNOTIFY),
            (getter "WS_EX_OVERLAPPEDWINDOW" => c_WS_EX_OVERLAPPEDWINDOW),
            (getter "WS_EX_PALETTEWINDOW" => c_WS_EX_PALETTEWINDOW),
            (getter "WS_EX_RIGHT" => c_WS_EX_RIGHT),
            (getter "WS_EX_RIGHTSCROLLBAR" => c_WS_EX_RIGHTSCROLLBAR),
            (getter "WS_EX_RTLREADING" => c_WS_EX_RTLREADING),
            (getter "WS_EX_STATICEDGE" => c_WS_EX_STATICEDGE),
            (getter "WS_EX_TOOLWINDOW" => c_WS_EX_TOOLWINDOW),
            (getter "WS_EX_TOPMOST" => c_WS_EX_TOPMOST),
            (getter "WS_EX_TRANSPARENT" => c_WS_EX_TRANSPARENT),
            (getter "WS_EX_WINDOWEDGE" => c_WS_EX_WINDOWEDGE),
            (getter "WS_GROUP" => c_WS_GROUP),
            (getter "WS_HSCROLL" => c_WS_HSCROLL),
            (getter "WS_ICONIC" => c_WS_ICONIC),
            (getter "WS_MAXIMIZE" => c_WS_MAXIMIZE),
            (getter "WS_MAXIMIZEBOX" => c_WS_MAXIMIZEBOX),
            (getter "WS_MINIMIZE" => c_WS_MINIMIZE),
            (getter "WS_MINIMIZEBOX" => c_WS_MINIMIZEBOX),
            (getter "WS_OVERLAPPED" => c_WS_OVERLAPPED),
            (getter "WS_OVERLAPPEDWINDOW" => c_WS_OVERLAPPEDWINDOW),
            (getter "WS_POPUP" => c_WS_POPUP),
            (getter "WS_POPUPWINDOW" => c_WS_POPUPWINDOW),
            (getter "WS_SIZEBOX" => c_WS_SIZEBOX),
            (getter "WS_SYSMENU" => c_WS_SYSMENU),
            (getter "WS_TABSTOP" => c_WS_TABSTOP),
            (getter "WS_THICKFRAME" => c_WS_THICKFRAME),
            (getter "WS_TILED" => c_WS_TILED),
            (getter "WS_TILEDWINDOW" => c_WS_TILEDWINDOW),
            (getter "WS_VISIBLE" => c_WS_VISIBLE),
            (getter "WS_VSCROLL" => c_WS_VSCROLL),
            (getter "HEADER" => c_HEADER),
            (getter "LINK" => c_LINK),
            (getter "LISTVIEW" => c_LISTVIEW),
            (getter "TREEVIEW" => c_TREEVIEW),
            (getter "TABCONTROL" => c_TABCONTROL),
            (getter "IPADDRESS" => c_IPADDRESS),
            (getter "PAGESCROLLER" => c_PAGESCROLLER),
            (getter "ANIMATE" => c_ANIMATE),
            (getter "MONTHCAL" => c_MONTHCAL),
            (getter "DATETIMEPICK" => c_DATETIMEPICK),
            (getter "COMBOBOXEX" => c_COMBOBOXEX),
            (getter "NATIVEFONTCTL" => c_NATIVEFONTCTL),
            (getter "TOOLBAR" => c_TOOLBAR),
            (getter "REBAR" => c_REBAR),
            (getter "TOOLTIPS" => c_TOOLTIPS),
            (getter "STATUS" => c_STATUS),
            (getter "TRACKBAR" => c_TRACKBAR),
            (getter "UPDOWN" => c_UPDOWN),
            (getter "PROGRESS" => c_PROGRESS),
            (getter "HOTKEY" => c_HOTKEY),
            (static method "initCommonControls" => noop_method),
            (static method "initCommonControlsEx" => dialog_init_common_controls_ex),
            (static method "getOctetAddress" => dialog_octet_address),
            (static method "getStringAddress" => dialog_string_address),
            (static method "chooseColor" => dialog_choose_color),
            (static method "messageBox" => dialog_message_box),
            (method "loadResource" => noop_method),
            (method "makeTemplate" => dialog_make_template),
            (method "open" => dialog_open),
            (method "close" => dialog_close),
            (method "getItem" => dialog_get_item),
            (method "getItemID" => dialog_get_item_id),
            (method "getItemClassName" => dialog_get_item_class_name),
            (method "setItemLong" => dialog_set_item_long),
            (method "getItemLong" => dialog_get_item_long),
            (method "setItemInt" => dialog_set_item_int),
            (method "getItemInt" => dialog_get_item_int),
            (method "setItemText" => dialog_set_item_text),
            (method "getItemText" => dialog_get_item_text),
            (method "setItemEnabled" => dialog_set_item_enabled),
            (method "getItemEnabled" => dialog_get_item_enabled),
            (method "setItemFocus" => noop_method),
            (method "getItemLeft" => dialog_item_left),
            (method "getItemTop" => dialog_item_top),
            (method "getItemWidth" => dialog_item_width),
            (method "getItemHeight" => dialog_item_height),
            (method "setItemPos" => dialog_set_item_pos),
            (method "setItemSize" => dialog_set_item_size),
            (method "setItemBitmap" => noop_method),
            (method "isExistentItem" => dialog_is_existent_item),
            (method "lockItemUpdate" => dialog_lock_item_update),
            (method "unlockItemUpdate" => dialog_unlock_item_update),
            (method "sendItemMessage" => dialog_send_item_message),
            (method "getBaseUnits" => dialog_get_base_units),
            (method "mapRect" => dialog_map_rect),
            (method "invalidateRect" => dialog_invalidate_rect),
            (method "invalidateAll" => dialog_invalidate_rect),
            (method "setPos" => dialog_set_pos),
            (method "setSize" => dialog_set_size),
            (method "setActive" => noop_method),
            (method "getWindowRect" => dialog_get_window_rect),
            (method "getClientRect" => dialog_get_client_rect),
            (method "onInit" => dialog_native_callback_false),
            (method "onCommand" => dialog_native_callback_false),
            (method "onNotify" => dialog_native_callback_false),
            (method "onHScroll" => dialog_native_callback_false),
            (method "onVScroll" => dialog_native_callback_false),
            (method "onSize" => dialog_native_callback_false),
            (method "show" => noop_method),
            (method "openPropertySheet" => dialog_zero_method),
            (method "propSheetMessage" => dialog_zero_method),
            (method "setMessageResult" => dialog_zero_method),
            (method "insertTab" => dialog_insert_tab),
            (method "deleteTab" => dialog_delete_tab),
            (method "deleteAllTab" => dialog_delete_all_tabs),
            (method "getCurSel" => dialog_get_cur_sel),
            (method "setCurSel" => dialog_set_cur_sel),
            (method "selectTab" => noop_method),
            (method "openProgress" => dialog_open_progress),
            (method "closeProgress" => dialog_close_progress),
            (method "getScrollInfo" => dialog_get_scroll_info),
            (method "setScrollInfo" => dialog_set_scroll_info),
            (method "bringToFront" => noop_method),
            (getter "left" => dialog_get_left),
            (getter "top" => dialog_get_top),
            (getter "width" => dialog_get_width),
            (getter "height" => dialog_get_height),
            (getter "modeless" => dialog_get_modeless),
            (setter "modeless" => dialog_set_modeless),
            (getter "HWND" => dialog_get_hwnd),
            (getter "icon" => dialog_get_icon),
            (setter "icon" => dialog_set_icon),
            (getter "isValid" => dialog_is_valid),
            (getter "propsheet" => dialog_propsheet_get),
            (getter "progress" => dialog_get_progress),
            (getter "progressValue" => dialog_get_progress_value),
            (setter "progressValue" => dialog_set_progress_value),
            (getter "progressCanceled" => dialog_get_progress_canceled),
            (setter "progressCanceled" => dialog_set_progress_canceled),
        }
    }
}

fn noop_method(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}
fn dialog_zero_method(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(0))
}
fn dialog_native_callback_false(
    _vm: &mut Vm,
    _this: ObjId,
    _args: &[Value],
) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(0))
}
fn dialog_init_common_controls_ex(
    _vm: &mut Vm,
    _this: ObjId,
    _args: &[Value],
) -> Result<Value, TjsThrow> {
    Ok(Value::bool(true))
}
fn dialog_lock_item_update(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::bool(false))
}
fn dialog_unlock_item_update(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::bool(true))
}
fn dialog_invalidate_rect(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::bool(true))
}

native_class! {
    class Win32Header: WIN32_HEADER_CLASS {
        name: "WIN32Dialog.Header";
        state: HeaderState;
        construct: header_construct;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (method "store" => header_store),
            (getter "dlgItems" => header_get_dlg_items),
            (setter "dlgItems" => header_set_dlg_items),
        }
    }
}

native_class! {
    class Win32Items: WIN32_ITEMS_CLASS {
        name: "WIN32Dialog.Items";
        state: ItemsState;
        construct: items_construct;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (method "store" => items_store),
        }
    }
}

native_class! {
    class Win32Bitmap: WIN32_BITMAP_CLASS {
        name: "WIN32Dialog.Bitmap";
        state: BitmapState;
        construct: bitmap_construct;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
        }
    }
}

native_class! {
    class Win32SolidBrush: WIN32_SOLIDBRUSH_CLASS {
        name: "WIN32Dialog.SolidBrush";
        state: SolidBrushState;
        construct: solid_brush_construct;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
        }
    }
}

#[derive(Default)]
struct DrawItemState {}
impl NativeState for DrawItemState {}

#[derive(Default)]
struct NotifyState {}
impl NativeState for NotifyState {}

fn draw_item_construct(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}
fn notify_construct(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}
fn draw_item_zero_get(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(0))
}
fn draw_item_rect_get(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(dict_ints(vm, &[("x", 0), ("y", 0), ("w", 0), ("h", 0)]))
}

native_class! {
    class Win32DrawItem: WIN32_DRAWITEM_CLASS {
        name: "WIN32Dialog.DrawItem";
        state: DrawItemState;
        construct: draw_item_construct;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (getter "ctrlType" => draw_item_zero_get),
            (getter "ctrlID" => draw_item_zero_get),
            (getter "itemID" => draw_item_zero_get),
            (getter "itemAction" => draw_item_zero_get),
            (getter "itemState" => draw_item_zero_get),
            (getter "itemData" => draw_item_zero_get),
            (getter "itemRect" => draw_item_rect_get),
            (getter "hwndItem" => draw_item_zero_get),
            (method "draw" => noop_method),
        }
    }
}

native_class! {
    class Win32Notify: WIN32_NOTIFY_CLASS {
        name: "WIN32Dialog.Notify";
        state: NotifyState;
        construct: notify_construct;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (getter "hwndFrom" => draw_item_zero_get),
            (getter "idFrom" => draw_item_zero_get),
            (getter "code" => draw_item_zero_get),
            (method "getByte" => dialog_zero_method),
            (method "getWord" => dialog_zero_method),
            (method "getDWord" => dialog_zero_method),
        }
    }
}

native_class! {
    class Win32Blob: WIN32_BLOB_CLASS {
        name: "WIN32Dialog.Blob";
        state: BlobState;
        construct: blob_construct;
        members: {
            (method "finalize" => tjs2::native::empty_finalize),
            (getter "pointer" => blob_get_pointer),
            (method "getByte" => blob_get_byte_m),
            (method "getWord" => blob_get_word_m),
            (method "getDWord" => blob_get_dword_m),
            (method "getDWordLong" => blob_get_dword_long_m),
            (method "getText" => blob_get_text),
            (method "setByte" => blob_set_byte_m),
            (method "setWord" => blob_set_word_m),
            (method "setDWord" => blob_set_dword_m),
            (method "setDWordLong" => blob_set_dword_long_m),
            (method "setText" => blob_set_text),
            (method "ReferPointer" => blob_refer_pointer),
        }
    }
}

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.register_native_class(&WIN32_DIALOG_CLASS)?;
    ctx.register_nested_native_class("WIN32Dialog", "Header", &WIN32_HEADER_CLASS)?;
    ctx.register_nested_native_class("WIN32Dialog", "Items", &WIN32_ITEMS_CLASS)?;
    ctx.register_nested_native_class("WIN32Dialog", "Bitmap", &WIN32_BITMAP_CLASS)?;
    ctx.register_nested_native_class("WIN32Dialog", "SolidBrush", &WIN32_SOLIDBRUSH_CLASS)?;
    ctx.register_nested_native_class("WIN32Dialog", "DrawItem", &WIN32_DRAWITEM_CLASS)?;
    ctx.register_nested_native_class("WIN32Dialog", "Notify", &WIN32_NOTIFY_CLASS)?;
    ctx.register_nested_native_class("WIN32Dialog", "Blob", &WIN32_BLOB_CLASS)?;
    Ok(())
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "win32dialog.dll",
    register,
    unregister: None,
};
