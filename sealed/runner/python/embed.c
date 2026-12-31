// Starts CPython inside python-runner with no files: the standard library is compiled code in memory
// (python/freeze.py makes it), the bot's files come from the program itself (payload.rs), and the module
// `_arena` answers the bot API's requests (api.rs).
#define PY_SSIZE_T_CLEAN
#include <Python.h>
#include <stdint.h>

extern unsigned short arena_request(const char *method, const char *path, const char *body, size_t n, char **out, size_t *out_n);
extern void arena_free(char *p, size_t n);
extern const char *arena_file(const char *name, size_t *n);
extern char *arena_names(size_t *n);

static PyObject *request(PyObject *self, PyObject *args) {
    const char *method, *path, *body;
    Py_ssize_t n;
    if (!PyArg_ParseTuple(args, "ssy#", &method, &path, &body, &n)) return NULL;
    char *out; size_t out_n; unsigned short status;
    Py_BEGIN_ALLOW_THREADS
    status = arena_request(method, path, body, (size_t)n, &out, &out_n);
    Py_END_ALLOW_THREADS
    PyObject *r = Py_BuildValue("iy#", (int)status, out, (Py_ssize_t)out_n);
    arena_free(out, out_n);
    return r;
}
static PyObject *file(PyObject *self, PyObject *arg) {
    const char *name = PyUnicode_AsUTF8(arg);
    size_t n;
    if (!name) return NULL;
    const char *b = arena_file(name, &n);
    if (!b) Py_RETURN_NONE;
    return PyBytes_FromStringAndSize(b, (Py_ssize_t)n);
}
static PyObject *names(PyObject *self, PyObject *unused) {
    size_t n;
    char *b = arena_names(&n);
    PyObject *r = PyUnicode_DecodeUTF8(b, (Py_ssize_t)n, NULL);
    arena_free(b, n);
    return r;
}
static PyMethodDef methods[] = {{"request", request, METH_VARARGS, NULL}, {"file", file, METH_O, NULL}, {"names", names, METH_NOARGS, NULL}, {NULL}};
static struct PyModuleDef module = {PyModuleDef_HEAD_INIT, "_arena", NULL, -1, methods};
static PyObject *init(void) { return PyModule_Create(&module); }

static uint32_t u32(const unsigned char *p) { return p[0] | p[1] << 8 | p[2] << 16 | (uint32_t)p[3] << 24; }

// lib: a u32 count, then for each module a u32 name length, the name, a byte (1: a package), a u32 length and the code.
int arena_python(const unsigned char *lib, const char *boot) {
    uint32_t count = u32(lib);
    struct _frozen *mods = calloc(count + 1, sizeof *mods);
    lib += 4;
    for (uint32_t i = 0; i < count; i++) {
        uint32_t n = u32(lib);
        mods[i].name = strndup((const char *)lib + 4, n);
        lib += 4 + n;
        mods[i].is_package = *lib++;
        mods[i].size = (int)u32(lib);
        mods[i].code = lib + 4;
        lib += 4 + mods[i].size;
    }
    PyImport_FrozenModules = mods;
    PyImport_AppendInittab("_arena", init);

    PyStatus st;
    PyPreConfig pre;
    PyPreConfig_InitIsolatedConfig(&pre);
    pre.utf8_mode = 1;
    st = Py_PreInitialize(&pre);
    if (PyStatus_Exception(st)) Py_ExitStatusException(st);
    PyConfig c;
    PyConfig_InitIsolatedConfig(&c);
    c.site_import = 0;
    c.write_bytecode = 0;
    c.pathconfig_warnings = 0;
    c.module_search_paths_set = 1;
    PyConfig_SetString(&c, &c.program_name, L"bot");
    wchar_t **paths[] = {&c.executable, &c.base_executable, &c.home, &c.prefix, &c.base_prefix, &c.exec_prefix, &c.base_exec_prefix, &c.stdlib_dir};
    for (size_t i = 0; i < sizeof paths / sizeof *paths; i++) PyConfig_SetString(&c, paths[i], L"/bot");
    st = Py_InitializeFromConfig(&c);
    PyConfig_Clear(&c);
    if (PyStatus_Exception(st)) Py_ExitStatusException(st);
    int bad = PyRun_SimpleString(boot);
    return Py_FinalizeEx() < 0 || bad ? 1 : 0;
}
