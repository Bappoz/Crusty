#include <stdio.h>
#include <stdlib.h>
int main(){int a[3]; a[0]=1;a[1]=2;a[2]=3; int *p=a; p=p+1; printf("%d\n",*p); p++; printf("%d\n",*p); return 0;}