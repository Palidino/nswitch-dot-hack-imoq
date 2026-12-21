// The Vita's system message dialog (SceMsgDialog) for vita-step's cross-save
// screens (cloud.rs). C, for the headers' struct layouts and their inline
// set-up (the common dialog's magic number, the SDK version). vitaGL draws
// the dialog over the frame when vglSwapBuffers is given GL_TRUE.
#include <string.h>
#include <psp2/message_dialog.h>

static char text[SCE_MSG_DIALOG_USER_MSG_SIZE];
static char labels[3][64];

static void copy(char *to, size_t n, const char *from) {
    strncpy(to, from, n - 1);
    to[n - 1] = 0;
}

// A message with buttons of `type` (SceMsgDialogButtonType); for type 5
// (three buttons) `b1`..`b3` are their labels. 0 when shown.
int vita_step_dialog_open(const char *msg, int type, const char *b1, const char *b2, const char *b3) {
    static SceMsgDialogButtonsParam buttons;
    static SceMsgDialogUserMessageParam user;
    SceMsgDialogParam param;
    copy(text, sizeof text, msg);
    memset(&buttons, 0, sizeof buttons);
    memset(&user, 0, sizeof user);
    user.buttonType = type;
    user.msg = (const SceChar8 *)text;
    if (type == SCE_MSG_DIALOG_BUTTON_TYPE_3BUTTONS) {
        copy(labels[0], sizeof labels[0], b1 ? b1 : "");
        copy(labels[1], sizeof labels[1], b2 ? b2 : "");
        copy(labels[2], sizeof labels[2], b3 ? b3 : "");
        buttons.msg1 = labels[0];
        buttons.msg2 = labels[1];
        buttons.msg3 = labels[2];
        user.buttonParam = &buttons;
    }
    sceMsgDialogParamInit(&param);
    param.mode = SCE_MSG_DIALOG_MODE_USER_MSG;
    param.userMsgParam = &user;
    return sceMsgDialogInit(&param);
}

// 1 while shown, 2 once answered or closed (SceCommonDialogStatus).
int vita_step_dialog_status(void) {
    return sceMsgDialogGetStatus();
}

// The button pressed once finished (1, 2, 3; 0 for none), and the dialog
// let go of.
int vita_step_dialog_end(void) {
    SceMsgDialogResult r;
    memset(&r, 0, sizeof r);
    sceMsgDialogGetResult(&r);
    sceMsgDialogTerm();
    return r.buttonId;
}

// Closes a shown dialog (its status goes to finished, no button).
void vita_step_dialog_close(void) {
    sceMsgDialogClose();
}
